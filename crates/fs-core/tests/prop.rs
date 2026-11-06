//! Property test over random R/C/L/V/I circuits (layer 2): every circuit plans, runs
//! in check mode (T0 and T1 in lockstep, bitwise), produces finite rows, and a circuit with only
//! DC sources stays at its operating point. Seeded and reproducible; `FS_PROP_N` sets the count
//! (default 150; the M0 gate runs >= 1000).

mod common;

use common::*;
use fs_core::{ExecTier, PlanOptions, Sim, plan_with};
use fs_ir::Circuit;
use fs_ir::output::Waveforms;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // SplitMix64
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// Log-uniform in [lo, hi].
    fn log(&mut self, lo: f64, hi: f64) -> f64 {
        lo * fs_libm::exp(self.unit() * fs_libm::log(hi / lo))
    }
}

/// A random valid circuit: a resistor spanning tree to ground (DC path for every node), extra
/// resistors and capacitors, V sources from distinct nodes to ground (no V loops), I sources,
/// at most one inductor between nodes not driven by a V source (no V/L loops).
fn random_circuit(seed: u64) -> (Circuit, bool) {
    let mut r = Rng(seed);
    let mut b = B::new();
    let n = 2 + r.below(7) as usize;
    let name = |k: usize| {
        if k == 0 {
            "0".to_string()
        } else {
            format!("n{k}")
        }
    };
    for k in 1..=n {
        let to = r.below(k as u64) as usize;
        b.r(&format!("rt{k}"), &name(k), &name(to), r.log(10.0, 1e5));
    }
    for k in 0..r.below(n as u64 + 1) {
        let (a, c) = (
            1 + r.below(n as u64) as usize,
            r.below(n as u64 + 1) as usize,
        );
        if a != c {
            b.r(&format!("rx{k}"), &name(a), &name(c), r.log(10.0, 1e5));
        }
    }
    for k in 0..1 + r.below(n as u64) {
        let (a, c) = (
            1 + r.below(n as u64) as usize,
            r.below(n as u64 + 1) as usize,
        );
        if a != c {
            b.cap(&format!("c{k}"), &name(a), &name(c), r.log(1e-12, 1e-6));
        }
    }
    let mut dc_only = true;
    let mut vnodes = vec![];
    for k in 0..r.below(3) {
        let a = 1 + r.below(n as u64) as usize;
        if vnodes.contains(&a) {
            continue;
        }
        vnodes.push(a);
        let w = wave(&mut r, &mut dc_only, 5.0);
        b.v(&format!("v{k}"), &name(a), "0", w);
    }
    for k in 0..r.below(3) {
        let (a, c) = (
            1 + r.below(n as u64) as usize,
            r.below(n as u64 + 1) as usize,
        );
        if a != c {
            let w = wave(&mut r, &mut dc_only, 1e-3);
            b.i(&format!("i{k}"), &name(a), &name(c), w);
        }
    }
    if r.below(3) == 0 {
        let (a, c) = (
            1 + r.below(n as u64) as usize,
            r.below(n as u64 + 1) as usize,
        );
        if a != c && !vnodes.contains(&a) && !vnodes.contains(&c) {
            b.ind("l1", &name(a), &name(c), r.log(1e-6, 1e-2));
        }
    }
    let tstop = [1e-6, 1e-5, 1e-4, 1e-3][r.below(4) as usize];
    b.tran(0.0, tstop, None, false);
    (b.build(), dc_only)
}

fn wave(r: &mut Rng, dc_only: &mut bool, amp: f64) -> TWave {
    if r.below(2) == 0 {
        TWave::Dc((r.unit() * 2.0 - 1.0) * amp)
    } else {
        *dc_only = false;
        let per = r.log(1e-7, 1e-3);
        TWave::Pulse([
            0.0,
            (r.unit() * 2.0 - 1.0) * amp,
            per * r.unit(),
            per * 0.01,
            per * 0.02,
            per * 0.3,
            per,
        ])
    }
}

#[test]
fn random_circuits_check_mode() {
    let n: u64 = std::env::var("FS_PROP_N")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(150);
    let mut total_points = 0;
    for seed in 0..n {
        let (c, dc_only) = random_circuit(seed);
        let p = plan_with(&c, &PlanOptions::default(), REG)
            .unwrap_or_else(|d| panic!("seed {seed}: plan declined {d:?}"));
        let mut sim = Sim::new(&p).unwrap();
        let mut w = Waveforms::default();
        let st = sim
            .run_tran(ExecTier::Check, &mut w)
            .unwrap_or_else(|e| panic!("seed {seed}: {e}\n{}", c.to_json()));
        total_points += st.points;
        for col in &w.data {
            assert!(
                col.iter().all(|v| v.is_finite()),
                "seed {seed}: non-finite row"
            );
        }
        if dc_only {
            // stays at the OP (node voltages only; branch currents are tiny absolute values)
            for (k, col) in w.data.iter().enumerate() {
                if !w.columns[k].starts_with("V(") {
                    continue;
                }
                let v0 = col[0];
                let dev = col.iter().fold(0.0f64, |m, v| {
                    if (v - v0).abs() > m {
                        (v - v0).abs()
                    } else {
                        m
                    }
                });
                assert!(
                    dev <= 1e-6 * (1.0 + v0.abs()),
                    "seed {seed}: DC circuit drifted by {dev} on {}",
                    w.columns[k]
                );
            }
        }
    }
    println!("{n} random circuits, {total_points} points, T0 == T1 bitwise");
}
