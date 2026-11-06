use crate::mnagen::{self, Mna, MnaOpts};
use crate::verify;
use crate::*;

const PRM: PivotParams = PivotParams::DEFAULT;

/// Full differential check of one matrix (see `verify::differential`).
fn check(m: &Mna, force: Option<u32>) -> Option<ReorderInfo> {
    let rules = if m.n % 3 == 0 {
        OrderRules::PROPOSED
    } else {
        OrderRules::FSSPEC1
    };
    // FSSPEC-2's capped L phase too, with caps that end the phase early on small matrices
    let cap = [0, 1, 4, LPhase::FSSPEC2_CAP][m.n % 4];
    let capped = verify::differential_rule(
        m,
        force,
        m.n % 2 == 1,
        OrderRules::PROPOSED,
        LPhase::Capped(cap),
        2,
        4,
        &mut |_| {},
    );
    if let Err(e) = capped {
        panic!("n {} Capped({cap}): {e}", m.n);
    }
    match verify::differential(m, force, m.n % 2 == 0, rules, 2, 4) {
        Ok(o) => o.info,
        Err(e) => panic!("n {}: {e}", m.n),
    }
}

/// Capped L phase: S1 keeps L units first only while their degree is within the cap; `p` is the
/// leading L run; FSSPEC-1's rule is unchanged.
#[test]
fn capped_l_phase_static() {
    // star: L hub 0, N node 1 tied to the hub, L leaves 2..=7 tied to the hub
    let mut e = vec![(0, 0)];
    for k in 1..=7u32 {
        e.extend([(k, k), (0, k), (k, 0)]);
    }
    let mut nl = vec![false; 8];
    nl[1] = true;
    let pat = Pattern {
        n: 8,
        entries: e,
        nonlinear_row: nl.clone(),
        nonlinear_col: nl,
    };
    let (seq_all, p_all) = Symbolic::analyze(&pat).unwrap().static_sequence();
    let leaves_hub_n: Vec<(u32, u32)> = (2..=7).chain([0, 1]).map(|k| (k, k)).collect();
    assert_eq!((seq_all.clone(), p_all), (leaves_hub_n.clone(), 7));
    // cap 1: every leaf (degree 1) and then the hub (degree 1) qualify: FSSPEC-1's order
    let s1 = Symbolic::analyze_rule(&pat, LPhase::Capped(1)).unwrap();
    assert_eq!(s1.static_sequence(), (leaves_hub_n, 7));
    // cap 0: the phase ends at once; minimum degree with column ties takes the N node first
    let s0 = Symbolic::analyze_rule(&pat, LPhase::Capped(0)).unwrap();
    let (seq0, p0) = s0.static_sequence();
    assert_eq!(seq0[0], (1, 1));
    assert_eq!(p0, 0);
    assert_ne!(s0.program_hash(), s1.program_hash());
}

#[test]
fn small_dense_hand_checked() {
    // [[4, 1, 0], [2, 5, 1], [0, 1, 3]]: all diagonal pivots, no fill beyond the pattern
    let e = vec![
        (0, 0, 4.0),
        (0, 1, 1.0),
        (1, 0, 2.0),
        (1, 1, 5.0),
        (1, 2, 1.0),
        (2, 1, 1.0),
        (2, 2, 3.0),
    ];
    let pat = Pattern {
        n: 3,
        entries: e.iter().map(|&(r, c, _)| (r, c)).collect(),
        ..Default::default()
    };
    let sym = Symbolic::analyze(&pat).unwrap();
    let mut v = vec![0.0; sym.n_slots()];
    for &(r, c, x) in &e {
        v[sym.slot(r, c).unwrap() as usize] = x;
    }
    for tier in [Tier::Ref, Tier::Tape] {
        let mut num = Numeric::new(&sym, tier);
        num.reorder(&v, PRM).unwrap();
        assert!(num.last_reorder().static_passed());
        let mut b = vec![5.0, 8.0, 4.0]; // x = [1, 1, 1]
        num.solve(&mut b);
        for x in &b {
            assert!((x - 1.0).abs() < 1e-15, "{b:?}");
        }
    }
    // literal check of one entry against the spec formulas
    let mut num = Numeric::new(&sym, Tier::Ref);
    num.reorder(&v, PRM).unwrap();
    let (seq, _) = num.pivot_sequence();
    let ent = num.factor_entries();
    for &(i, j, x) in &ent {
        let (r, c) = (seq[i as usize].0, seq[j as usize].1);
        if i == j && i == 0 {
            assert_eq!(x, 1.0 / e.iter().find(|q| q.0 == r && q.1 == c).unwrap().2);
        }
    }
}

/// Branch pivot rule: a 0 V probe source (branch 3) between n10 (1) and n10c (2),
/// n10 tied to n7 (0) by `g`, a tiny conductance `gd` plus a current `b2` on n10c. The
/// structural matching pivots the branch column on row n10 (huge `g`), so back substitution
/// forms `i = g * (V7 - V10)` by cancellation (error ~eps * g * 21); the rule pivots it on
/// n10c. Returns (branch current, exact current, branch columns moved).
fn branch_probe(g: f64, gd: f64, swap: bool, tier: Tier) -> (f64, f64, u64) {
    let b2 = -1.02e-9;
    // unknown indices: n7, n10, n10c, branch; `swap` declares n10c before n10
    let (a, b) = if swap { (2u32, 1u32) } else { (1, 2) };
    let e = [
        (0, 0, 1.0 + g),
        (0, a, -g),
        (a, 0, -g),
        (a, a, g),
        (a, 3, 1.0),
        (b, b, gd),
        (b, 3, -1.0),
        (3, a, 1.0),
        (3, b, -1.0),
    ];
    let pat = Pattern {
        n: 4,
        entries: e.iter().map(|&(r, c, _)| (r, c)).collect(),
        ..Default::default()
    };
    let sym = Symbolic::analyze(&pat).unwrap();
    let mut v = vec![0.0; sym.n_slots()];
    for &(r, c, x) in &e {
        v[sym.slot(r, c).unwrap() as usize] = x;
    }
    let mut num = Numeric::new(&sym, tier);
    num.reorder(&v, PRM).unwrap();
    let mut x = vec![0.0; 4];
    x[0] = 21.0;
    x[b as usize] = b2;
    num.solve(&mut x);
    // exact: i = gd * V10c - b2, V10c = V10 = 21 - i - i / g
    let exact = (21.0 * gd - b2) / (1.0 + gd + gd / g);
    (x[3], exact, num.stats().branch_moved)
}

#[test]
fn branch_pivot_rule() {
    for tier in [Tier::Ref, Tier::Tape] {
        for swap in [false, true] {
            for g in [1e3, 1e5, 1e7] {
                let (i, exact, moved) = branch_probe(g, 1e-12, swap, tier);
                assert!(
                    (i - exact).abs() <= 1e-9 * exact.abs(),
                    "g {g} swap {swap} {tier:?}: i {i:e} exact {exact:e}"
                );
                // n10c first: the structural matching already picks it
                assert_eq!(moved > 0, !swap, "g {g} swap {swap}");
            }
        }
        // below the ratio the structural sequence stays (no change for well-scaled rows)
        let (_, _, moved) = branch_probe(1e-7, 1e-12, false, tier);
        assert_eq!(moved, 0);
        // smallest weight exactly 0 (n10c's only other entry is 0 at this iterate): no magnitude
        // to compare against, the rule does not act at any g (6ad9ef31)
        for g in [1e3, 1e7, 1e15] {
            let (_, _, moved) = branch_probe(g, 0.0, false, tier);
            assert_eq!(moved, 0, "gd 0 g {g} {tier:?}");
        }
    }
    // the dense verifier's independent mirror of the rule takes the same decision and the full
    // differential (T0, T1, dense right-looking factor) agrees on these matrices
    for (swap, gd) in [(false, 1e-12), (true, 1e-12), (false, 0.0)] {
        for g in [1e-7, 1e3, 1e7] {
            let (a, b) = if swap { (2u32, 1u32) } else { (1, 2) };
            let m = Mna {
                n: 4,
                entries: vec![
                    (0, 0, 1.0 + g),
                    (0, a, -g),
                    (a, 0, -g),
                    (a, a, g),
                    (a, 3, 1.0),
                    (b, b, gd),
                    (b, 3, -1.0),
                    (3, a, 1.0),
                    (3, b, -1.0),
                ],
                nonlinear_row: Vec::new(),
                nonlinear_col: Vec::new(),
                rhs: vec![21.0, 0.0, 0.0, 0.0],
            };
            let o = verify::differential(&m, None, false, OrderRules::FSSPEC1, 2, 4)
                .unwrap_or_else(|e| panic!("g {g} gd {gd} swap {swap}: {e}"));
            assert_eq!(
                o.branch_moved,
                !swap && gd > 0.0 && g > 1.0,
                "g {g} gd {gd} swap {swap}"
            );
        }
    }
}

/// The branch pivot rule acts on coupling conductances only. (a) Node n1 (0) carries only
/// gmin (1e-12) plus the +-1 incidences of two branch currents (V1 n1-n2 = col 2, V2 n1-0 =
/// col 3); n2 (1) carries 1e-11: V2's 1.0 incidence is no conductance. (b) LTC4009 shape: n1 (0)
/// tied to ground by 1 S and nothing else, n2 (1) coupled to n3 (2) by 1.1e-11 S, a 0 V source
/// (col 3) from n1 to n2: pivoting the source current on n1 forms it as one product (no
/// cancellation), so the 1 S diagonal does not count. Both kept the structural sequence before
/// the rule moved them (ratio 1e11 / 9e10; +49 % Newton failures on the LTC4009 examples).
#[test]
fn branch_rule_needs_coupling() {
    type Entries = &'static [(u32, u32, f64)];
    let cases: [(Entries, Vec<f64>); 2] = [
        (
            &[
                (0, 0, 1e-12),
                (0, 2, 1.0),
                (0, 3, 1.0),
                (1, 1, 1e-11),
                (1, 2, -1.0),
                (2, 0, 1.0),
                (2, 1, -1.0),
                (3, 0, 1.0),
            ],
            vec![0.0, 0.0, 1.0, 2.0],
        ),
        (
            &[
                (0, 0, 1.0),
                (0, 3, 1.0),
                (1, 1, 1.1e-11),
                (1, 2, -1.1e-11),
                (1, 3, -1.0),
                (2, 1, -1.1e-11),
                (2, 2, 1.0 + 1.1e-11),
                (3, 0, 1.0),
                (3, 1, -1.0),
            ],
            vec![0.0, 0.0, 1.0, 0.0],
        ),
    ];
    for (k, (e, rhs)) in cases.iter().enumerate() {
        let pat = Pattern {
            n: 4,
            entries: e.iter().map(|&(r, c, _)| (r, c)).collect(),
            ..Default::default()
        };
        let sym = Symbolic::analyze(&pat).unwrap();
        let mut v = vec![0.0; sym.n_slots()];
        for &(r, c, x) in e.iter() {
            v[sym.slot(r, c).unwrap() as usize] = x;
        }
        for tier in [Tier::Ref, Tier::Tape] {
            let mut num = Numeric::new(&sym, tier);
            num.reorder(&v, PRM).unwrap();
            assert_eq!(num.stats().branch_moved, 0, "case {k} {tier:?}");
        }
        let m = Mna {
            n: 4,
            entries: e.to_vec(),
            nonlinear_row: Vec::new(),
            nonlinear_col: Vec::new(),
            rhs: rhs.clone(),
        };
        let o = verify::differential(&m, None, false, OrderRules::FSSPEC1, 2, 4).unwrap();
        assert!(!o.branch_moved, "case {k}");
    }
}

/// The verifier's branch rule path is exercised by the random MNA families (value-aware first
/// sequences occur), so the differential tests cover it. The rule needs row weights 1e10 apart:
/// conductances from 1e-12 to 1e6 S.
#[test]
fn branch_rule_in_random_families() {
    let mut moved = 0;
    for seed in 0..400u64 {
        let nodes = 4 + (seed as usize % 20);
        let mut o = MnaOpts::mixed(nodes);
        o.g_lo = 1e-12;
        o.g_hi = 1e6;
        let m = mnagen::mna(&o, seed);
        if let Ok(o) = verify::differential(&m, None, false, OrderRules::FSSPEC1, 1, 1) {
            moved += o.branch_moved as u32;
        }
    }
    assert!(moved >= 5, "{moved} random MNA cases move a branch pivot");
}

#[test]
fn empty_and_tiny() {
    let sym = Symbolic::analyze(&Pattern::default()).unwrap();
    assert_eq!(sym.n_slots(), 0);
    let mut num = Numeric::new(&sym, Tier::Tape);
    num.reorder(&[], PRM).unwrap();
    num.solve(&mut []);
    let pat = Pattern {
        n: 1,
        entries: vec![(0, 0)],
        ..Default::default()
    };
    let sym = Symbolic::analyze(&pat).unwrap();
    for tier in [Tier::Ref, Tier::Tape] {
        let mut num = Numeric::new(&sym, tier);
        assert_eq!(num.reorder(&[0.0], PRM), Err(LuError::Singular { col: 0 }));
        num.reorder(&[2.0], PRM).unwrap();
        let mut b = [3.0];
        num.solve(&mut b);
        assert_eq!(b[0], 1.5);
        assert_eq!(
            num.factor(&[0.0], PRM),
            Err(LuError::Pivot { step: 0, col: 0 })
        );
        let mut b = [3.0];
        num.solve(&mut b);
        assert!(b[0].is_nan());
    }
}

#[test]
fn invalid_and_singular_patterns() {
    let pat = Pattern {
        n: 2,
        entries: vec![(0, 2)],
        ..Default::default()
    };
    assert_eq!(
        Symbolic::analyze(&pat).err(),
        Some(LuError::InvalidPattern { row: 0, col: 2 })
    );
    let pat = Pattern {
        n: 2,
        entries: vec![(0, 0), (1, 0)],
        ..Default::default()
    };
    assert_eq!(
        Symbolic::analyze(&pat).err(),
        Some(LuError::StructurallySingular { col: 1 })
    );
    let pat = Pattern {
        n: 2,
        entries: vec![(0, 0)],
        nonlinear_row: vec![true],
        ..Default::default()
    };
    assert!(matches!(
        Symbolic::analyze(&pat),
        Err(LuError::InvalidPattern { .. })
    ));
}

#[test]
fn mna_branch_pairing() {
    // node 0 -- R -- ground, V source between node 0 and ground (branch 1): zero diagonal
    let e = [(0, 0, 1e-3), (0, 1, 1.0), (1, 0, 1.0)];
    let pat = Pattern {
        n: 2,
        entries: e.iter().map(|&(r, c, _)| (r, c)).collect(),
        ..Default::default()
    };
    let sym = Symbolic::analyze(&pat).unwrap();
    let (seq, _) = sym.static_sequence();
    // column 1 (branch) has no diagonal: matched with node row 0, node column 0 with branch row 1
    let mut s = seq.clone();
    s.sort();
    assert_eq!(s, vec![(0, 1), (1, 0)]);
}

#[test]
fn random_mna_differential() {
    let mut passed = 0;
    let mut total = 0;
    for seed in 0..60u64 {
        let nodes = 4 + (seed as usize % 20);
        let m = mnagen::mna(&MnaOpts::mixed(nodes), seed);
        if let Some(info) = check(&m, None) {
            total += 1;
            passed += info.static_passed() as usize;
        }
        let m2 = Mna {
            nonlinear_row: Vec::new(),
            nonlinear_col: Vec::new(),
            ..m
        };
        check(&m2, None);
    }
    assert!(total > 30, "too many singular cases: {total}");
    let _ = passed;
}

#[test]
fn forced_fallback_every_step() {
    for seed in 0..12u64 {
        let m = mnagen::mna(&MnaOpts::mixed(6 + seed as usize % 6), 1000 + seed);
        let n = m.n as u32;
        for s in 0..n {
            check(&m, Some(s));
        }
    }
}

#[test]
fn random_structure_differential() {
    for seed in 0..80u64 {
        let n = 2 + (seed as usize % 14);
        let m = mnagen::random_sparse(n, 0.25, 0.7, seed);
        check(&m, None);
        check(&m, Some(seed as u32 % n as u32));
    }
}

#[test]
fn pivot_failure_same_step_both_tiers() {
    for seed in 0..30u64 {
        let m = mnagen::mna(&MnaOpts::mixed(10), 5000 + seed);
        let Ok(sym) = Symbolic::analyze(&m.pattern()) else {
            continue;
        };
        let vals = m.values(&sym);
        let mut t0 = Numeric::new(&sym, Tier::Ref);
        let mut t1 = Numeric::new(&sym, Tier::Tape);
        if t0.reorder(&vals, PRM).is_err() {
            continue;
        }
        t1.reorder(&vals, PRM).unwrap();
        // zero a whole column of A: its pivot (or an earlier one) fails in both tiers alike
        let (seq, _) = t0.pivot_sequence();
        let c = seq[seq.len() / 2].1;
        let mut v2 = vals.clone();
        for &(r, cc, _) in &m.entries {
            if cc == c {
                v2[sym.slot(r, cc).unwrap() as usize] = 0.0;
            }
        }
        let e0 = t0.factor(&v2, PRM);
        let e1 = t1.factor(&v2, PRM);
        assert_eq!(e0, e1);
        assert!(e0.is_err());
        let s0 = t0
            .factor_step(&v2, PRM)
            .and_then(|_| t0.factor_iter(&v2, PRM));
        let s1 = t1
            .factor_step(&v2, PRM)
            .and_then(|_| t1.factor_iter(&v2, PRM));
        assert_eq!(s0, s1);
        // NaN input fails too
        let mut v3 = vals.clone();
        v3[0] = f64::NAN;
        assert_eq!(t0.factor(&v3, PRM).is_err(), t1.factor(&v3, PRM).is_err());
    }
}

#[test]
fn hex_float_parse() {
    use crate::matfile::parse_float;
    assert_eq!(parse_float("0x1p+0"), Some(1.0));
    assert_eq!(parse_float("-0x1.9p+3"), Some(-12.5));
    assert_eq!(
        parse_float("0x1.b93b78a653c3dp+18"),
        Some(f64::from_bits(0x411b_93b7_8a65_3c3d))
    );
    assert_eq!(parse_float("0x0p+0"), Some(0.0));
    assert_eq!(parse_float("1.5e3"), Some(1500.0));
}

/// The fast ordering engine (Tier::Tape) against the reference engine (Tier::Ref) on matrices
/// beyond the dense verifier's size: same pivots, L phase, static steps, first failure, entries
/// and factor bits; with the static path, a forced Markowitz search from step 0 and from a
/// random step, gmin-only nodes and badly scaled conductances.
#[test]
fn fast_order_engine_equals_reference() {
    let mut fallbacks = 0;
    for seed in 0..48u64 {
        let mut rng = mnagen::Rng(seed ^ 0x5eed);
        let nodes = [20, 60, 150, 400][seed as usize % 4];
        let mut o = MnaOpts::mixed(nodes);
        if seed % 3 == 1 {
            o.g_hi = 1e6;
            o.gmin_ctrl = nodes / 8;
        }
        if seed % 5 == 2 {
            o.gmin = 0.0;
        }
        let m = mnagen::mna(&o, seed);
        let pats = [m.pattern(), m.pattern_all_l()];
        for pat in &pats {
            let Ok(sym) = Symbolic::analyze(pat) else {
                continue;
            };
            let v = m.values(&sym);
            for force in [None, Some(0), Some(rng.below(m.n) as u32)] {
                let ro = ReorderOptions {
                    force_fail_at: force,
                    ..Default::default()
                };
                let mut a = Numeric::new(&sym, Tier::Ref);
                let mut b = Numeric::new(&sym, Tier::Tape);
                let ra = a.reorder_with(&v, PRM, ro);
                let rb = b.reorder_with(&v, PRM, ro);
                assert_eq!(ra, rb, "seed {seed} force {force:?}");
                assert_eq!(a.last_static_failure(), b.last_static_failure());
                if ra.is_err() {
                    continue;
                }
                fallbacks += !a.last_reorder().static_passed() as u32;
                assert_eq!(a.pivot_sequence(), b.pivot_sequence(), "seed {seed}");
                assert_eq!(a.last_reorder(), b.last_reorder());
                assert_eq!(verify::ir_entries(&a), verify::ir_entries(&b));
                if force.is_none() {
                    let pa = sym
                        .probe_order(&v, PRM, OrderRules::PROPOSED, true)
                        .unwrap();
                    let pb = sym
                        .probe_order(&v, PRM, OrderRules::PROPOSED, false)
                        .unwrap();
                    assert_eq!(pa, pb, "seed {seed}");
                }
            }
        }
    }
    assert!(fallbacks > 40, "{fallbacks}");
}

/// the reorder program memo of a shared [`Symbolic`] (two simulations of one
/// structure, verify on: every hit is rebuilt and compared) gives the same pivots, entries and
/// factor bits as an analysis without the memo, and does hit.
#[test]
fn reorder_memo_is_bitwise_neutral() {
    let mut hits = 0;
    for seed in 0..24u64 {
        let mut rng = mnagen::Rng(seed ^ 0x5eed);
        let nodes = [20, 60, 150][seed as usize % 3];
        let m = mnagen::mna(&MnaOpts::mixed(nodes), seed);
        let pat = m.pattern();
        let (Ok(plain), Ok(memo)) = (Symbolic::analyze(&pat), Symbolic::analyze(&pat)) else {
            continue;
        };
        memo.enable_memo(2, true);
        let v = m.values(&plain);
        for tier in [Tier::Ref, Tier::Tape] {
            for force in [Some(0), Some(rng.below(m.n) as u32), Some(0)] {
                let ro = ReorderOptions {
                    force_fail_at: force,
                    ..Default::default()
                };
                let mut a = Numeric::new(&plain, tier);
                let ra = a.reorder_with(&v, PRM, ro);
                for _point in 0..2 {
                    let mut b = Numeric::new(&memo, tier);
                    assert_eq!(ra, b.reorder_with(&v, PRM, ro), "seed {seed}");
                    if ra.is_ok() {
                        assert_eq!(a.pivot_sequence(), b.pivot_sequence());
                        assert_eq!(verify::ir_entries(&a), verify::ir_entries(&b));
                    }
                }
            }
        }
        assert_eq!(plain.memo_stats(), crate::MemoStats::default());
        hits += memo.memo_stats().hits;
    }
    assert!(hits > 20, "{hits}");
}

/// Factor `e` (row, col, value) with the normal rules (`PRM`) and with the singular recovery
/// (`pivtol = 0`, `ReorderOptions::recovery`) in both tiers; returns (normal ok, recovery
/// solutions of `b` per tier) and checks that the tiers agree bitwise.
type Sol = Option<(Vec<f64>, Vec<(u32, u32)>)>;

fn recovery_case(n: usize, e: &[(u32, u32, f64)], b: &[f64]) -> (bool, Option<Vec<f64>>) {
    let pat = Pattern {
        n,
        entries: e.iter().map(|&(r, c, _)| (r, c)).collect(),
        ..Default::default()
    };
    let sym = Symbolic::analyze(&pat).unwrap();
    let mut v = vec![0.0; sym.n_slots()];
    for &(r, c, x) in e {
        v[sym.slot(r, c).unwrap() as usize] += x;
    }
    let p0 = PivotParams { pivtol: 0.0, ..PRM };
    let ro = ReorderOptions {
        recovery: true,
        ..Default::default()
    };
    let mut normal = None;
    let mut sols: Vec<Sol> = vec![];
    for tier in [Tier::Ref, Tier::Tape] {
        let mut num = Numeric::new(&sym, tier);
        let ok = num.reorder(&v, PRM).is_ok();
        assert!(
            normal.is_none_or(|n| n == ok),
            "tiers disagree on the normal reorder"
        );
        normal = Some(ok);
        sols.push(num.reorder_with(&v, p0, ro).ok().map(|()| {
            let mut x = b.to_vec();
            num.solve(&mut x);
            (x, num.pivot_sequence().0)
        }));
    }
    let bits = |s: &Sol| {
        s.as_ref()
            .map(|(x, q)| (x.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), q.clone()))
    };
    assert_eq!(
        bits(&sols[0]),
        bits(&sols[1]),
        "tiers disagree on the recovery"
    );
    (normal.unwrap(), sols.swap_remove(0).map(|(x, _)| x))
}

#[test]
fn static_program_lazy() {
    // the static (S1) program is built only when used; a Numeric that leaves the static
    // order at step 0 never builds it, and every result equals the eager flow bitwise.
    let mut built_by_static = 0;
    for seed in 0..30u64 {
        let m = mnagen::mna(&MnaOpts::mixed(5 + seed as usize % 15), seed);
        let sym = Symbolic::analyze(&m.pattern()).unwrap();
        assert!(sym.inner.s1.get().is_none(), "built at analyze");
        let v = m.values(&sym);
        // static_counts: the layout's counts, without building the program
        let (sc_ent, sc_pairs) = sym.static_counts();
        assert!(sym.inner.s1.get().is_none(), "built by static_counts");
        // slots: Program::slots equals the static build's layout
        let prog = sym.inner.s1().0.clone();
        assert_eq!(prog.nent, sym.n_slots());
        assert_eq!(
            (sc_ent, sc_pairs),
            (prog.info().entries as u64, prog.info().pairs)
        );
        for &sl in &sym.inner.slot_of_pidx {
            assert_eq!(prog.ent_src[sl as usize], sl);
        }
        for tier in [Tier::Ref, Tier::Tape] {
            let sym = Symbolic::analyze(&m.pattern()).unwrap();
            let mk = ReorderOptions {
                force_fail_at: Some(0),
                ..Default::default()
            };
            // lazy: Markowitz from step 0 first, then the static order
            let mut a = Numeric::new(&sym, tier);
            let ra = a.reorder_with(&v, PRM, mk).is_ok();
            let differs = a.pivot_sequence().0 != sym.static_sequence().0;
            if ra && differs {
                assert!(
                    sym.inner.s1.get().is_none(),
                    "built by a non-static reorder"
                );
            }
            // peak counters: never below a program that was installed
            let pa = ra.then(|| a.info());
            let rb = a.reorder(&v, PRM).is_ok();
            for i in pa.into_iter().chain(rb.then(|| a.info())) {
                let st = a.stats();
                assert!(st.peak_entries >= i.entries as u64 && st.peak_pairs >= i.pairs);
                assert!(st.peak_entries > 0);
            }
            // (the branch pivot rule's value-aware sequence has its own program)
            if rb
                && a.last_reorder().static_steps as usize == sym.n()
                && a.pivot_sequence().0 == sym.static_sequence().0
            {
                assert!(sym.inner.s1.get().is_some());
                built_by_static += 1;
            }
            // eager: the static program installed by a factorization before any reorder
            let mut b = Numeric::new(&sym, tier);
            let fb = b.factor(&v, PRM).is_ok();
            let rb2 = b.reorder(&v, PRM).is_ok();
            assert_eq!(rb, rb2);
            if rb && fb {
                let mut xa: Vec<f64> = (0..sym.n()).map(|i| 1.0 + i as f64).collect();
                let mut xb = xa.clone();
                a.solve(&mut xa);
                b.solve(&mut xb);
                let bits = |x: &[f64]| x.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
                assert_eq!(bits(&xa), bits(&xb), "seed {seed} {tier:?}");
            }
        }
    }
    assert!(built_by_static > 10, "{built_by_static}");
}

#[test]
fn singular_recovery_structural_first() {
    // the recovery's first pass is the structural Markowitz from step 0 (as
    // `force_fail_at: Some(0)` with pivtol 0): exactly-zero stamps (capacitors at an OP) count.
    // Counting them out (the second pass only) gave c7552 9.0M instead of 95k LU entries.
    let n = 6u32;
    let mut e = vec![];
    for i in 0..n {
        e.push((i, i, 2.0 + i as f64));
        if i + 1 < n {
            e.push((i, i + 1, -1.0));
            e.push((i + 1, i, -1.0));
        }
    }
    // exact-zero entries (structural, value 0)
    e.extend([
        (0, 5, 0.0),
        (5, 0, 0.0),
        (1, 4, 0.0),
        (4, 1, 0.0),
        (0, 3, 0.0),
    ]);
    let pat = Pattern {
        n: n as usize,
        entries: e.iter().map(|&(r, c, _)| (r, c)).collect(),
        ..Default::default()
    };
    let sym = Symbolic::analyze(&pat).unwrap();
    let mut v = vec![0.0; sym.n_slots()];
    for &(r, c, x) in &e {
        v[sym.slot(r, c).unwrap() as usize] += x;
    }
    let p0 = PivotParams { pivtol: 0.0, ..PRM };
    for tier in [Tier::Ref, Tier::Tape] {
        let mut num = Numeric::new(&sym, tier);
        let rec = ReorderOptions {
            recovery: true,
            ..Default::default()
        };
        num.reorder_with(&v, p0, rec).unwrap();
        let (q_rec, e_rec) = (num.pivot_sequence().0, num.last_reorder().entries);
        let mk = ReorderOptions {
            force_fail_at: Some(0),
            ..Default::default()
        };
        num.reorder_with(&v, p0, mk).unwrap();
        assert_eq!(q_rec, num.pivot_sequence().0, "{tier:?}");
        assert_eq!(e_rec, num.last_reorder().entries, "{tier:?}");
    }
}

#[test]
fn singular_recovery_leak_cluster() {
    // tests/decks/core/piv_clu: a-b tied by 1e5 S, each leaking 1e-12 S to c, c 1 S to ground,
    // 1 pA into a. The leaks vanish in the diagonal sums (1e5 + 1e-12 == 1e5), the normal order
    // cancels the cluster to an exact 0; the recovery solves the assembled matrix exactly as
    // LTspice does: V(a) = V(b) = -2.5e11, V(c) = -0.5.
    let (g, l) = (1e5, 1e-12);
    let e = [
        (0, 0, g),
        (0, 0, l),
        (0, 1, -g),
        (0, 2, -l),
        (1, 0, -g),
        (1, 1, g),
        (1, 1, l),
        (1, 2, -l),
        (2, 0, -l),
        (2, 1, -l),
        (2, 2, 1.0),
        (2, 2, l),
        (2, 2, l),
    ];
    let (normal, x) = recovery_case(3, &e, &[1e-12, 0.0, 0.0]);
    assert!(
        !normal,
        "the normal order no longer fails: the probe lost its point"
    );
    let x = x.expect("recovery solves");
    for (v, want) in x.iter().zip([-2.5e11, -2.5e11, -0.5]) {
        assert!((v - want).abs() <= 1e-9 * want.abs(), "{x:?}");
    }
}

#[test]
fn singular_recovery_tiny_and_exact_zero() {
    // a 1e-22 S pivot: below pivtol, accepted by the recovery (LTspice: piv_r22)
    let (normal, x) = recovery_case(1, &[(0, 0, 1e-22)], &[1e-22]);
    assert!(!normal);
    assert_eq!(x.expect("recovery solves"), vec![1.0]);
    // an exactly singular matrix stays singular
    let e = [(0, 0, 1.0), (0, 1, 1.0), (1, 0, 1.0), (1, 1, 1.0)];
    let (normal, x) = recovery_case(2, &e, &[1.0, 1.0]);
    assert!(!normal && x.is_none(), "{x:?}");
}

/// G14: the symbolic multiply-add count equals the program's pair
/// count; a budget one below declines at S1 with that count (nothing allocated); the budget of
/// the `Symbolic` also governs reorders (a forced Markowitz order with more pairs than the
/// static one is declined, one with at most as many is built).
#[test]
fn g14_size_budget() {
    let mut static_hits = 0;
    let (mut reorder_hits, mut reorder_ok) = (0, 0);
    for seed in 0..60u64 {
        let n = 3 + (seed as usize % 20);
        let m = mnagen::random_sparse(n, 0.3, 0.7, seed);
        let pat = m.pattern_all_l();
        let Ok(sym) = Symbolic::analyze(&pat) else {
            continue;
        };
        let info = sym.info();
        let fma = info.pairs;
        let at = Symbolic::analyze_limited(&pat, LPhase::All, fma).expect("at the budget");
        assert_eq!(at.info(), info);
        if fma == 0 {
            continue;
        }
        match Symbolic::analyze_limited(&pat, LPhase::All, fma - 1) {
            Err(LuError::TooLarge(sz)) => {
                static_hits += 1;
                // exact, or a lower bound > budget and <= the true count: both give fma
                assert_eq!((sz.fma, sz.budget, sz.n), (fma, fma - 1, n as u64));
                assert!(sz.entries <= info.entries as u64 && !sz.over_cap());
                assert!(sz.to_string().contains("fs_lumaxfma"), "{sz}");
            }
            r => panic!("seed {seed}: budget {} accepted: {r:?}", fma - 1),
        }
        // reorder: Markowitz from step 0 under the static program's count as budget
        let vals = m.values(&sym);
        let ro = ReorderOptions {
            force_fail_at: Some(0),
            ..Default::default()
        };
        let mut free = Numeric::new(&sym, Tier::Tape);
        if free.reorder_with(&vals, PRM, ro).is_err() {
            continue;
        }
        let fma_re = free.info().pairs;
        for tier in [Tier::Ref, Tier::Tape] {
            let mut lim = Numeric::new(&at, tier);
            match lim.reorder_with(&vals, PRM, ro) {
                Err(LuError::TooLarge(sz)) => {
                    assert!(fma_re > fma, "seed {seed}: declined {sz:?}");
                    assert_eq!((sz.fma, sz.budget), (fma_re, fma));
                    reorder_hits += 1;
                }
                Ok(()) => {
                    assert!(fma_re <= fma, "seed {seed}: {fma_re} > budget {fma} built");
                    reorder_ok += 1;
                }
                Err(e) => panic!("seed {seed}: {e:?}"),
            }
        }
    }
    assert!(static_hits > 20, "static declines {static_hits}");
    assert!(
        reorder_hits > 0 && reorder_ok > 0,
        "reorder {reorder_hits}/{reorder_ok}"
    );
}

/// G14 decision identity of the ordering's lower bound: for every budget from 0 to
/// one above the exact count, `analyze_limited` declines exactly when the exact multiply-adds
/// exceed the budget, and a decline never reports more than the exact counts.
#[test]
fn g14_decline_iff_over_budget() {
    let mut declines = 0;
    for seed in 0..40u64 {
        let n = 4 + (seed as usize % 30);
        let m = if seed % 2 == 0 {
            mnagen::random_sparse(n, 0.25, 0.7, seed)
        } else {
            mnagen::mna(&mnagen::MnaOpts::mixed(n), seed)
        };
        for (pat, lphase) in [
            (m.pattern_all_l(), LPhase::All),
            (m.pattern(), LPhase::Capped(4)),
        ] {
            let Ok(sym) = Symbolic::analyze_limited(&pat, lphase, u64::MAX) else {
                continue;
            };
            let info = sym.info();
            let fma = info.pairs;
            let step = (fma / 300).max(1);
            let budgets = (0..=fma + 1)
                .step_by(step as usize)
                .chain([fma.saturating_sub(1), fma]);
            for b in budgets {
                match Symbolic::analyze_limited(&pat, lphase, b) {
                    Ok(s) => {
                        assert!(fma <= b, "seed {seed}: {fma} > budget {b} built");
                        assert_eq!(s.info(), info);
                    }
                    Err(LuError::TooLarge(sz)) => {
                        assert!(fma > b, "seed {seed}: {fma} <= budget {b} declined");
                        assert!(sz.fma > b && sz.fma <= fma, "seed {seed} b {b}: {sz:?}");
                        assert!(sz.entries <= info.entries as u64, "seed {seed}: {sz:?}");
                        declines += 1;
                    }
                    Err(e) => panic!("seed {seed}: {e:?}"),
                }
            }
        }
    }
    assert!(declines > 1000, "declines {declines}");
}

/// G14 caps: a budget above the index cap is clamped to it (`LuSize::budget`), and the
/// message of a capped program names the index limit, not the option.
#[test]
fn g14_cap_message() {
    let sz = LuSize {
        n: 10,
        fma: fs_spec::guards::G14_LU_FMA_CAP + 1,
        entries: 100,
        budget: fs_spec::guards::G14_LU_FMA_CAP,
        exact: false,
        looped: false,
    };
    assert!(sz.over_cap());
    let s = sz.to_string();
    assert!(s.contains("index limit") && s.contains("at least"), "{s}");
    let m = mnagen::random_sparse(8, 0.3, 0.7, 3);
    let sym = Symbolic::analyze_limited(&m.pattern(), LPhase::All, u64::MAX).expect("small");
    assert_eq!(
        sym.info(),
        Symbolic::analyze(&m.pattern()).expect("small").info()
    );
}

/// Hybrid S1: the sequence is a permutation, its first `p` steps are L x L and step `p`
/// is not, both tiers agree bitwise and the solution solves the system.
fn hybrid_case(m: &Mna, lphase: LPhase, k: u32) -> usize {
    let pat = m.pattern();
    let s1 = S1Order::Hybrid(k);
    let Ok(sym) = Symbolic::analyze_s1(&pat, lphase, DEFAULT_MAX_FMA, s1) else {
        assert!(
            Symbolic::analyze_rule(&pat, lphase).is_err(),
            "hybrid fails alone"
        );
        return 0;
    };
    let again = Symbolic::analyze_s1(&pat, lphase, DEFAULT_MAX_FMA, s1).unwrap();
    assert_eq!(
        sym.static_sequence(),
        again.static_sequence(),
        "determinism"
    );
    let (seq, p) = sym.static_sequence();
    let n = m.n;
    let (mut rs, mut cs) = (vec![false; n], vec![false; n]);
    for &(r, c) in &seq {
        assert!(!rs[r as usize] && !cs[c as usize], "not a permutation");
        rs[r as usize] = true;
        cs[c as usize] = true;
    }
    assert_eq!(seq.len(), n);
    let nl = |v: &[bool], i: u32| v.get(i as usize).copied().unwrap_or(false);
    let is_l = |&(r, c): &(u32, u32)| !nl(&m.nonlinear_row, r) && !nl(&m.nonlinear_col, c);
    assert!(seq[..p as usize].iter().all(is_l), "p run not L");
    if (p as usize) < n {
        assert!(!is_l(&seq[p as usize]), "p run ends early");
    }
    let v = m.values(&sym);
    let mut sols = vec![];
    for tier in [Tier::Ref, Tier::Tape] {
        let mut num = Numeric::new(&sym, tier);
        if num.reorder(&v, PRM).is_err() {
            sols.push(None);
            continue;
        }
        let mut x = m.rhs.clone();
        num.solve(&mut x);
        sols.push(Some(x.iter().map(|v| v.to_bits()).collect::<Vec<_>>()));
        // residual against the generated stamps
        let mut res = m.rhs.clone();
        let mut scale = vec![0.0f64; n];
        for &(r, c, a) in &m.entries {
            res[r as usize] -= a * x[c as usize];
            scale[r as usize] += (a * x[c as usize]).abs();
        }
        for i in 0..n {
            assert!(
                res[i].abs() <= 1e-7 * (scale[i] + m.rhs[i].abs()) + 1e-300,
                "residual row {i}: {} (scale {})",
                res[i],
                scale[i]
            );
        }
    }
    assert_eq!(sols[0], sols[1], "tiers differ");
    sols[0].is_some() as usize
}

#[test]
fn hybrid_s1_random() {
    let mut solved = 0;
    for seed in 0..60u64 {
        let m = mnagen::mna(&MnaOpts::mixed(4 + seed as usize % 30), seed);
        let all_l = Mna {
            nonlinear_row: Vec::new(),
            nonlinear_col: Vec::new(),
            ..m.clone()
        };
        for k in [1, 4, S1Order::HYBRID_MAX_K] {
            for lp in [
                LPhase::Capped(LPhase::FSSPEC2_CAP),
                LPhase::Capped(1),
                LPhase::All,
            ] {
                solved += hybrid_case(&m, lp, k);
                solved += hybrid_case(&all_l, lp, k);
            }
        }
    }
    assert!(solved > 400, "{solved}");
}

#[test]
fn hybrid_s1_grid_with_shorts() {
    // a resistive w x w grid; every 3rd horizontal resistor is a 0 V source (branch unknown),
    // pads to ground by V sources: singletons and shorts; fill must not exceed min degree's
    let w = 24u32;
    let node = |x: u32, y: u32| y * w + x;
    let mut e: Vec<(u32, u32, f64)> = vec![];
    let mut nb = w * w;
    let g = |a: u32, b: u32, e: &mut Vec<(u32, u32, f64)>| {
        e.extend([(a, a, 1.0), (b, b, 1.0), (a, b, -1.0), (b, a, -1.0)]);
    };
    for y in 0..w {
        for x in 0..w {
            if x + 1 < w {
                if (x + y) % 3 == 0 {
                    let (a, b) = (node(x, y), node(x + 1, y));
                    e.extend([(a, nb, 1.0), (b, nb, -1.0), (nb, a, 1.0), (nb, b, -1.0)]);
                    nb += 1;
                } else {
                    g(node(x, y), node(x + 1, y), &mut e);
                }
            }
            if y + 1 < w {
                g(node(x, y), node(x, y + 1), &mut e);
            }
        }
    }
    for p in [node(0, 0), node(w - 1, w - 1), node(w / 2, w / 2)] {
        e.extend([(p, nb, 1.0), (nb, p, 1.0)]);
        nb += 1;
    }
    // merge duplicate stamps
    let mut acc: std::collections::BTreeMap<(u32, u32), f64> = Default::default();
    for (r, c, x) in e {
        *acc.entry((r, c)).or_insert(0.0) += x;
    }
    let n = nb as usize;
    let m = Mna {
        n,
        entries: acc.into_iter().map(|((r, c), x)| (r, c, x)).collect(),
        nonlinear_row: vec![],
        nonlinear_col: vec![],
        rhs: (0..n)
            .map(|i| if i >= (w * w) as usize { 1.0 } else { 0.0 })
            .collect(),
    };
    let lp = LPhase::Capped(LPhase::FSSPEC2_CAP);
    assert_eq!(hybrid_case(&m, lp, 4), 1);
    let md = Symbolic::analyze_rule(&m.pattern(), lp)
        .unwrap()
        .info()
        .pairs;
    let hy = Symbolic::analyze_s1(&m.pattern(), lp, DEFAULT_MAX_FMA, S1Order::Hybrid(4))
        .unwrap()
        .info()
        .pairs;
    assert!(hy <= md, "hybrid {hy} > min degree {md}");
}

#[test]
fn hybrid_s1_option_bounds() {
    let m = mnagen::mna(&MnaOpts::mixed(6), 1);
    let lp = LPhase::Capped(LPhase::FSSPEC2_CAP);
    for k in [0, S1Order::HYBRID_MAX_K + 1] {
        let r = Symbolic::analyze_s1(&m.pattern(), lp, DEFAULT_MAX_FMA, S1Order::Hybrid(k));
        assert!(r.is_err());
    }
    // the default rule is the S1 of analyze_rule
    let a = Symbolic::analyze_s1(&m.pattern(), lp, DEFAULT_MAX_FMA, S1Order::MinDegree).unwrap();
    let b = Symbolic::analyze_rule(&m.pattern(), lp).unwrap();
    assert_eq!(a.static_sequence(), b.static_sequence());
}

#[test]
fn amd_is_a_permutation() {
    let mut rng = mnagen::Rng(7);
    for t in 0..300 {
        let n = 1 + rng.below(80);
        let deg = 1 + rng.below(6);
        let mut adj: Vec<Vec<u32>> = vec![vec![]; n];
        for i in 0..n {
            for _ in 0..rng.below(deg + 1) {
                let j = rng.below(n);
                if j != i {
                    adj[i].push(j as u32);
                    adj[j].push(i as u32);
                }
            }
        }
        // a hub to exercise the dense-node rule
        if t % 5 == 0 && n > 20 {
            for j in 1..n {
                adj[0].push(j as u32);
                adj[j].push(0);
            }
        }
        for a in adj.iter_mut() {
            a.sort_unstable();
            a.dedup();
        }
        let o = crate::order::amd(adj.clone(), None);
        let mut seen = vec![false; n];
        for &x in &o {
            assert!(!seen[x as usize], "t {t}: duplicate {x}");
            seen[x as usize] = true;
        }
        assert_eq!(o.len(), n, "t {t}");
        assert_eq!(o, crate::order::amd(adj, None), "determinism");
    }
}

/// Loop tier: a loop program (pair budget 1, loop budget unlimited) gives bitwise the
/// factors, solutions, pivot failures and reorder results of the pair program of the same
/// pivots, in both tiers, for full, step + iter and reorder factorizations (random MNA with a
/// nonlinear partition, so p < n, and with every step forced into the Markowitz fallback).
#[test]
fn loop_tier_equals_pair_program() {
    let mut looped_cases = 0;
    for seed in 0..80u64 {
        let nodes = 4 + (seed as usize % 24);
        let m = mnagen::mna(&MnaOpts::mixed(nodes), seed);
        let pat = m.pattern();
        let lp = LPhase::All;
        let Ok(pair) = Symbolic::analyze_s1(&pat, lp, u64::MAX, S1Order::MinDegree) else {
            continue;
        };
        let lo = Symbolic::analyze_s1_loop(&pat, lp, 1, S1Order::MinDegree, u64::MAX)
            .expect("loop budget unlimited");
        assert_eq!(pair.static_sequence(), lo.static_sequence(), "seed {seed}");
        assert_eq!(pair.n_slots(), lo.n_slots(), "seed {seed}");
        // the program info (stats lu_pairs / lu_entries) counts the same multiply-adds and
        // entries for a loop program as for the pair program (was 0 pairs)
        let (ip, il) = (pair.info(), lo.info());
        assert_eq!(
            (ip.pairs, ip.entries),
            (il.pairs, il.entries),
            "seed {seed}"
        );
        assert_eq!(ip.pairs, pair.static_counts().1, "seed {seed}");
        let looped = lo.static_counts().1 > 1;
        looped_cases += looped as usize;
        let v = m.values(&pair);
        let n = pair.n();
        // second value set: every value scaled (the iter precondition holds for factor_iter
        // after factor_step with the same values)
        let v2: Vec<f64> = v
            .iter()
            .enumerate()
            .map(|(i, x)| x * (1.0 + (i % 7) as f64 / 16.0))
            .collect();
        let b0: Vec<f64> = (0..n).map(|i| 1.0 + i as f64 / 3.0).collect();
        for tier in [Tier::Ref, Tier::Tape] {
            for force in [None, Some(0u32), Some((n / 2) as u32)] {
                let ro = ReorderOptions {
                    force_fail_at: force,
                    ..Default::default()
                };
                let mut a = Numeric::new(&pair, tier);
                let mut b = Numeric::new(&lo, tier);
                let trace = |num: &mut Numeric| {
                    let mut out: Vec<String> = Vec::new();
                    out.push(format!("{:?}", num.reorder_with(&v, PRM, ro)));
                    out.push(format!("{:?}", num.pivot_sequence()));
                    let mut x = b0.clone();
                    num.solve(&mut x);
                    out.push(format!(
                        "{:?}",
                        x.iter().map(|f| f.to_bits()).collect::<Vec<_>>()
                    ));
                    out.push(format!("{:?}", num.factor_step(&v2, PRM)));
                    num.solve_step(&b0);
                    out.push(format!("{:?}", num.factor_iter(&v2, PRM)));
                    let mut x = b0.clone();
                    num.solve_iter(&mut x);
                    out.push(format!(
                        "{:?}",
                        x.iter().map(|f| f.to_bits()).collect::<Vec<_>>()
                    ));
                    let f: Vec<(u32, u32, u64)> = num
                        .factor_entries()
                        .into_iter()
                        .map(|(i, j, x)| (i, j, x.to_bits()))
                        .collect();
                    out.push(format!("{f:?}"));
                    out.push(format!("{:?}", num.factor(&v, PRM)));
                    let mut x = b0.clone();
                    num.solve(&mut x);
                    out.push(format!(
                        "{:?}",
                        x.iter().map(|f| f.to_bits()).collect::<Vec<_>>()
                    ));
                    out
                };
                let (ta, tb) = (trace(&mut a), trace(&mut b));
                for (k, (x, y)) in ta.iter().zip(&tb).enumerate() {
                    assert_eq!(x, y, "seed {seed} {tier:?} force {force:?} item {k}");
                }
                assert!(force.is_some() || b.program_looped() == looped);
            }
        }
    }
    assert!(looped_cases > 40, "too few loop programs: {looped_cases}");
}

/// Step-factor reuse: T1 with reuse (pair and loop programs) gives bitwise the
/// T0 results for factor_step + factor_iter + solve over a value sequence with repeats, a miss
/// streak long enough to pause the probe, and repeats during and after the pause; reuse fires
/// in both program kinds (debug builds also recompute every hit and compare).
#[test]
fn step_reuse_equals_t0() {
    let (mut hits_pair, mut hits_loop) = (0u64, 0u64);
    let mut seq: Vec<usize> = vec![0, 0, 1, 1, 1, 2, 0, 0];
    seq.extend(3..23);
    seq.extend(std::iter::repeat_n(23, 80));
    seq.extend([24, 23, 23]);
    for seed in 0..40u64 {
        let nodes = 4 + (seed as usize % 20);
        let m = mnagen::mna(&MnaOpts::mixed(nodes), seed);
        let pat = m.pattern();
        let lp = LPhase::All;
        let Ok(pair) = Symbolic::analyze_s1(&pat, lp, u64::MAX, S1Order::MinDegree) else {
            continue;
        };
        let lo = Symbolic::analyze_s1_loop(&pat, lp, 1, S1Order::MinDegree, u64::MAX)
            .expect("loop budget unlimited");
        let v = m.values(&pair);
        let n = pair.n();
        let vk = |k: usize| -> Vec<f64> {
            v.iter()
                .enumerate()
                .map(|(i, x)| x * (1.0 + ((i + k) % 7) as f64 / 64.0 + k as f64 / 1024.0))
                .collect()
        };
        let b0: Vec<f64> = (0..n).map(|i| 1.0 + i as f64 / 3.0).collect();
        for sym in [&pair, &lo] {
            let trace = |num: &mut Numeric| {
                let mut out: Vec<String> = Vec::new();
                out.push(format!(
                    "{:?}",
                    num.reorder_with(&v, PRM, ReorderOptions::default())
                ));
                for &k in &seq {
                    let w = vk(k);
                    out.push(format!("{:?}", num.factor_step(&w, PRM)));
                    num.solve_step(&b0);
                    out.push(format!("{:?}", num.factor_iter(&w, PRM)));
                    let mut x = b0.clone();
                    num.solve_iter(&mut x);
                    out.push(format!(
                        "{:?}",
                        x.iter().map(|f| f.to_bits()).collect::<Vec<_>>()
                    ));
                }
                out
            };
            let mut a = Numeric::new(sym, Tier::Ref);
            let mut b = Numeric::new(sym, Tier::Tape);
            let (ta, tb) = (trace(&mut a), trace(&mut b));
            for (k, (x, y)) in ta.iter().zip(&tb).enumerate() {
                assert_eq!(x, y, "seed {seed} looped {} item {k}", b.program_looped());
            }
            assert_eq!(a.n.step_hits, 0, "T0 never reuses");
            if b.program_looped() {
                hits_loop += b.n.step_hits;
            } else {
                hits_pair += b.n.step_hits;
            }
        }
    }
    assert!(
        hits_pair > 100 && hits_loop > 100,
        "reuse hits pair {hits_pair} loop {hits_loop}"
    );
}

/// Multi-entry step cache: T1 with a 4-entry cache (pair and loop programs) gives
/// bitwise the T0 results over a sequence cycling through 4 step matrices with an extra one
/// per round (LRU evictions), a pivtol change, a miss streak that pauses the probe, a reorder
/// near the end; cache hits fire in both program kinds (debug builds recompute every hit).
#[test]
fn step_cache_equals_t0() {
    let (mut hits_pair, mut hits_loop) = (0u64, 0u64);
    let mut seq: Vec<(usize, bool)> = Vec::new();
    for r in 0..6 {
        for _ in 0..3 {
            seq.extend((0..4).map(|k| (k, r == 3)));
        }
        seq.push((4 + r, false));
    }
    seq.extend((10..60).map(|k| (k, false)));
    seq.extend([(0, false), (1, false), (0, false), (1, false)]);
    for seed in 0..30u64 {
        let nodes = 4 + (seed as usize % 20);
        let m = mnagen::mna(&MnaOpts::mixed(nodes), seed);
        let pat = m.pattern();
        let lp = LPhase::All;
        let Ok(pair) = Symbolic::analyze_s1(&pat, lp, u64::MAX, S1Order::MinDegree) else {
            continue;
        };
        let lo = Symbolic::analyze_s1_loop(&pat, lp, 1, S1Order::MinDegree, u64::MAX)
            .expect("loop budget unlimited");
        let v = m.values(&pair);
        let n = pair.n();
        let vk = |k: usize| -> Vec<f64> {
            v.iter()
                .enumerate()
                .map(|(i, x)| x * (1.0 + ((i + k) % 7) as f64 / 64.0 + k as f64 / 1024.0))
                .collect()
        };
        let b0: Vec<f64> = (0..n).map(|i| 1.0 + i as f64 / 3.0).collect();
        for sym in [&pair, &lo] {
            let trace = |num: &mut Numeric| {
                let mut out: Vec<String> = Vec::new();
                for (j, &(k, tol)) in seq.iter().enumerate() {
                    if j == 0 || j == seq.len() - 3 {
                        out.push(format!(
                            "{:?}",
                            num.reorder_with(&v, PRM, ReorderOptions::default())
                        ));
                    }
                    let prm = if tol {
                        PivotParams {
                            pivtol: PRM.pivtol * 2.0,
                            ..PRM
                        }
                    } else {
                        PRM
                    };
                    let w = vk(k);
                    out.push(format!("{:?}", num.factor_step(&w, prm)));
                    num.solve_step(&b0);
                    out.push(format!("{:?}", num.factor_iter(&w, prm)));
                    let mut x = b0.clone();
                    num.solve_iter(&mut x);
                    out.push(format!(
                        "{:?}",
                        x.iter().map(|f| f.to_bits()).collect::<Vec<_>>()
                    ));
                }
                out
            };
            let mut a = Numeric::new(sym, Tier::Ref);
            a.set_step_cache(4);
            let mut b = Numeric::new(sym, Tier::Tape);
            b.set_step_cache(4);
            let (ta, tb) = (trace(&mut a), trace(&mut b));
            for (k, (x, y)) in ta.iter().zip(&tb).enumerate() {
                assert_eq!(x, y, "seed {seed} looped {} item {k}", b.program_looped());
            }
            assert_eq!(a.n.step_hits, 0, "T0 never reuses");
            if b.program_looped() {
                hits_loop += b.n.step_hits;
            } else {
                hits_pair += b.n.step_hits;
            }
        }
    }
    assert!(
        hits_pair > 100 && hits_loop > 100,
        "cache hits pair {hits_pair} loop {hits_loop}"
    );
}

/// Loop budget: over the pair budget a program within the loop budget is built, one above
/// both declines naming the loop option; the loop tier off (0) keeps the pair decline.
#[test]
fn loop_tier_budget() {
    let m = mnagen::mna(&MnaOpts::mixed(20), 3);
    let pat = m.pattern();
    let lp = LPhase::All;
    let fma = Symbolic::analyze_s1(&pat, lp, u64::MAX, S1Order::MinDegree)
        .unwrap()
        .static_counts()
        .1;
    assert!(fma > 2);
    assert!(Symbolic::analyze_s1_loop(&pat, lp, 1, S1Order::MinDegree, fma).is_ok());
    match Symbolic::analyze_s1_loop(&pat, lp, 1, S1Order::MinDegree, fma - 1) {
        Err(LuError::TooLarge(sz)) => {
            assert!(
                sz.looped && sz.budget == fma - 1 && sz.fma > fma - 1,
                "{sz:?}"
            );
            assert!(sz.to_string().contains("fs_luloopfma"), "{sz}");
        }
        r => panic!("accepted: {:?}", r.map(|s| s.static_counts())),
    }
    match Symbolic::analyze_s1_loop(&pat, lp, 1, S1Order::MinDegree, 0) {
        Err(LuError::TooLarge(sz)) => assert!(!sz.looped && sz.to_string().contains("fs_lumaxfma")),
        r => panic!("accepted: {:?}", r.map(|s| s.static_counts())),
    }
}

/// `Numeric::solve_transposed_scratch` (error bound, G17) solves `A^T z = c` on
/// random MNA matrices for pair and loop programs, with the same bits in both tiers and both
/// program kinds, and is the adjoint of `solve` (`<A^-1 u, c> = <u, A^-T c>` to roundoff).
#[test]
fn solve_transposed_is_the_adjoint() {
    let mut tested = 0;
    for seed in 0..40u64 {
        let m = mnagen::mna(&MnaOpts::mixed(4 + seed as usize % 20), 500 + seed);
        let pat = m.pattern();
        let lp = LPhase::All;
        let Ok(pair) = Symbolic::analyze_s1(&pat, lp, u64::MAX, S1Order::MinDegree) else {
            continue;
        };
        let lo = Symbolic::analyze_s1_loop(&pat, lp, 1, S1Order::MinDegree, u64::MAX)
            .expect("loop budget unlimited");
        let n = m.n;
        let c: Vec<f64> = (0..n)
            .map(|i| 0.5 - ((i * 37) % 11) as f64 / 11.0)
            .collect();
        let u: Vec<f64> = (0..n).map(|i| ((i * 13) % 7) as f64 / 7.0 - 0.3).collect();
        let mut bits: Option<Vec<u64>> = None;
        for sym in [&pair, &lo] {
            let v = m.values(sym);
            for tier in [Tier::Ref, Tier::Tape] {
                let mut num = Numeric::new(sym, tier);
                if num
                    .reorder_with(&v, PRM, ReorderOptions::default())
                    .is_err()
                {
                    continue;
                }
                let (mut y, mut x) = (vec![0.0; n + 1], vec![0.0; n + 1]);
                let mut z = c.clone();
                num.solve_transposed_scratch(&mut z, &mut y, &mut x);
                let zb: Vec<u64> = z.iter().map(|f| f.to_bits()).collect();
                if std::ptr::eq(sym, &pair) {
                    match &bits {
                        None => bits = Some(zb),
                        Some(b) => assert_eq!(b, &zb, "seed {seed}: tiers differ"),
                    }
                }
                let mut r: Vec<f64> = c.iter().map(|v| -v).collect();
                let (mut amax, mut zmax, mut cmax) = (0.0f64, 0.0f64, 0.0f64);
                for &(i, j, a) in &m.entries {
                    r[j as usize] += a * z[i as usize];
                    amax = fs_spec::fmax(amax, a.abs());
                }
                for k in 0..n {
                    zmax = fs_spec::fmax(zmax, z[k].abs());
                    cmax = fs_spec::fmax(cmax, c[k].abs());
                }
                let rmax = r.iter().fold(0.0f64, |a, v| fs_spec::fmax(a, v.abs()));
                let res = rmax / (amax * zmax + cmax);
                assert!(
                    res < 1e-11,
                    "seed {seed} {tier:?}: transposed residual {res:e}"
                );
                let mut xu = u.clone();
                num.solve(&mut xu);
                let l: f64 = xu.iter().zip(&c).map(|(a, b)| a * b).sum();
                let rr: f64 = u.iter().zip(&z).map(|(a, b)| a * b).sum();
                let s: f64 = xu.iter().zip(&c).map(|(a, b)| (a * b).abs()).sum();
                assert!((l - rr).abs() <= 1e-10 * s, "seed {seed}: {l:e} vs {rr:e}");
                tested += 1;
            }
        }
    }
    assert!(tested >= 60, "tested {tested}");
}
