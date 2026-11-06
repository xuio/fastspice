//! Seeded random MNA-like matrices for tests, fuzzing and the static pass-rate study.
//!
//! Stamps follow MNA (ground dropped): resistors/conductances, independent V sources and
//! inductors (branch unknowns; V without series R has a zero diagonal), VCVS (branch), VCCS,
//! diodes (nonlinear conductance), behavioral current sources (nonlinear transconductances) and
//! behavioral voltage sources (branch with nonlinear control entries), gmin-only nodes that only
//! control other elements (MOS-gate-like), and gmin on node diagonals. Nonlinear stamps define
//! the ITER partition (rows and columns they touch). Voltage-defined elements never form loops.
#![allow(clippy::disallowed_methods)] // test-data generator, not spec arithmetic

use std::collections::BTreeMap;

use crate::{Pattern, Symbolic};

/// splitmix64.
#[derive(Clone, Debug)]
pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    pub fn f(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n.max(1) as u64) as usize
    }
    /// Log-uniform in [lo, hi]. fs-libm, not std: the generated matrices (and so the fuzzers'
    /// digests) must be the same on every platform (D33).
    pub fn logu(&mut self, lo: f64, hi: f64) -> f64 {
        let (a, b) = (fs_libm::log(lo), fs_libm::log(hi));
        fs_libm::exp(a + self.f() * (b - a))
    }
    pub fn sign(&mut self) -> f64 {
        if self.next_u64() & 1 == 0 { 1.0 } else { -1.0 }
    }
    pub fn chance(&mut self, p: f64) -> bool {
        self.f() < p
    }
}

/// Generator options (counts are per matrix).
#[derive(Clone, Debug)]
pub struct MnaOpts {
    pub nodes: usize,
    pub extra_edges: usize,
    /// Conductance range of resistors (S).
    pub g_lo: f64,
    pub g_hi: f64,
    pub vsrc: usize,
    /// Probability that a V source has a series resistance (diagonal -R, R in [r_lo, r_hi]).
    pub vsrc_rser: f64,
    pub r_lo: f64,
    pub r_hi: f64,
    /// Inductors: branch with diagonal -(ag0 L + Rser) in [1e-3, 1e4].
    pub inductors: usize,
    pub vcvs: usize,
    pub vccs: usize,
    pub diodes: usize,
    pub bcur: usize,
    pub bvolt: usize,
    /// Nodes connected only as controls of B/VCCS elements (diagonal = gmin only).
    pub gmin_ctrl: usize,
    /// gmin on every node diagonal (0 = none).
    pub gmin: f64,
}

impl MnaOpts {
    /// A mixed MNA circuit of about `nodes` nodes.
    pub fn mixed(nodes: usize) -> MnaOpts {
        MnaOpts {
            nodes,
            extra_edges: nodes / 2,
            g_lo: 1e-6,
            g_hi: 1e3,
            vsrc: (nodes / 10).max(1),
            vsrc_rser: 0.3,
            r_lo: 1e-3,
            r_hi: 1.0,
            inductors: nodes / 20,
            vcvs: nodes / 15,
            vccs: nodes / 15,
            diodes: nodes / 8,
            bcur: nodes / 10,
            bvolt: nodes / 20,
            gmin_ctrl: nodes / 25,
            gmin: 1e-12,
        }
    }
}

/// A generated matrix: summed stamps in IR coordinates (0-based), partition, RHS.
#[derive(Clone, Debug)]
pub struct Mna {
    pub n: usize,
    pub entries: Vec<(u32, u32, f64)>,
    pub nonlinear_row: Vec<bool>,
    pub nonlinear_col: Vec<bool>,
    pub rhs: Vec<f64>,
}

impl Mna {
    pub fn pattern(&self) -> Pattern {
        Pattern {
            n: self.n,
            entries: self.entries.iter().map(|&(r, c, _)| (r, c)).collect(),
            nonlinear_row: self.nonlinear_row.clone(),
            nonlinear_col: self.nonlinear_col.clone(),
        }
    }
    /// Pattern without the ITER partition (all-L).
    pub fn pattern_all_l(&self) -> Pattern {
        Pattern {
            nonlinear_row: Vec::new(),
            nonlinear_col: Vec::new(),
            ..self.pattern()
        }
    }
    /// Values in the slot order of `sym`.
    pub fn values(&self, sym: &Symbolic) -> Vec<f64> {
        let mut v = vec![0.0; sym.n_slots()];
        for &(r, c, x) in &self.entries {
            v[sym.slot(r, c).expect("entry in pattern") as usize] = x;
        }
        v
    }
}

struct Builder {
    m: BTreeMap<(u32, u32), f64>,
    nl_r: Vec<bool>,
    nl_c: Vec<bool>,
    nodes: usize,
    nb: usize,
}

impl Builder {
    /// Node k >= 1 is unknown k - 1; branch b is unknown nodes + b; node 0 is ground.
    fn add(&mut self, r: Option<usize>, c: Option<usize>, v: f64, nonlinear: bool) {
        if let (Some(r), Some(c)) = (r, c) {
            *self.m.entry((r as u32, c as u32)).or_insert(0.0) += v;
            if nonlinear {
                self.grow(r.max(c) + 1);
                self.nl_r[r] = true;
                self.nl_c[c] = true;
            }
        }
    }
    fn grow(&mut self, k: usize) {
        if self.nl_r.len() < k {
            self.nl_r.resize(k, false);
            self.nl_c.resize(k, false);
        }
    }
    fn node(&self, k: usize) -> Option<usize> {
        if k == 0 { None } else { Some(k - 1) }
    }
    fn branch(&mut self) -> usize {
        self.nb += 1;
        self.nodes + self.nb - 1
    }
    fn conductance(&mut self, a: usize, b: usize, g: f64, nl: bool) {
        let (na, nb) = (self.node(a), self.node(b));
        self.add(na, na, g, nl);
        self.add(nb, nb, g, nl);
        self.add(na, nb, -g, nl);
        self.add(nb, na, -g, nl);
    }
    fn vbranch(&mut self, a: usize, b: usize, k: usize) {
        let (na, nb) = (self.node(a), self.node(b));
        self.add(na, Some(k), 1.0, false);
        self.add(nb, Some(k), -1.0, false);
        self.add(Some(k), na, 1.0, false);
        self.add(Some(k), nb, -1.0, false);
    }
}

fn find(uf: &mut [usize], x: usize) -> usize {
    let mut x = x;
    while uf[x] != x {
        uf[x] = uf[uf[x]];
        x = uf[x];
    }
    x
}

/// Generate a matrix. Node numbers 1..=nodes(+gmin_ctrl), ground 0.
pub fn mna(o: &MnaOpts, seed: u64) -> Mna {
    let mut rng = Rng(seed ^ 0x5eed_1234_abcd_ef01);
    let nodes = o.nodes + o.gmin_ctrl;
    let mut b = Builder {
        m: BTreeMap::new(),
        nl_r: Vec::new(),
        nl_c: Vec::new(),
        nodes,
        nb: 0,
    };
    let ctrl_lo = o.nodes + 1; // gmin-only nodes: ctrl_lo..=nodes
    let pick = |rng: &mut Rng| rng.below(o.nodes + 1); // regular node or ground
    let pick_node = |rng: &mut Rng| 1 + rng.below(o.nodes);
    // spanning tree with resistors
    for k in 1..=o.nodes {
        let g = rng.logu(o.g_lo, o.g_hi);
        let to = rng.below(k);
        b.conductance(k, to, g, false);
    }
    for _ in 0..o.extra_edges {
        let (x, y) = (pick(&mut rng), pick(&mut rng));
        if x != y {
            let g = rng.logu(o.g_lo, o.g_hi);
            b.conductance(x, y, g, false);
        }
    }
    // voltage-defined elements: no loops (union-find over nodes incl. ground)
    let mut uf: Vec<usize> = (0..=nodes).collect();
    let vpair = |rng: &mut Rng, uf: &mut Vec<usize>| -> Option<(usize, usize)> {
        for _ in 0..8 {
            let x = pick_node(rng);
            let y = if rng.chance(0.5) { 0 } else { pick(rng) };
            let (fx, fy) = (find(uf, x), find(uf, y));
            if x != y && fx != fy {
                uf[fx] = fy;
                return Some((x, y));
            }
        }
        None
    };
    for _ in 0..o.vsrc {
        if let Some((x, y)) = vpair(&mut rng, &mut uf) {
            let k = b.branch();
            b.vbranch(x, y, k);
            if rng.chance(o.vsrc_rser) {
                let r = rng.logu(o.r_lo, o.r_hi);
                b.add(Some(k), Some(k), -r, false);
            }
        }
    }
    for _ in 0..o.inductors {
        let (x, y) = (pick_node(&mut rng), pick(&mut rng));
        if x != y {
            let k = b.branch();
            b.vbranch(x, y, k);
            let z = rng.logu(1e-3, 1e4);
            b.add(Some(k), Some(k), -z, false);
        }
    }
    for _ in 0..o.vcvs {
        if let Some((x, y)) = vpair(&mut rng, &mut uf) {
            let k = b.branch();
            b.vbranch(x, y, k);
            let (c, d) = (pick(&mut rng), pick(&mut rng));
            let gain = rng.logu(0.1, 1e5) * rng.sign();
            let (nc, nd) = (b.node(c), b.node(d));
            b.add(Some(k), nc, -gain, false);
            b.add(Some(k), nd, gain, false);
        }
    }
    let ctrl = |rng: &mut Rng| -> usize {
        if o.gmin_ctrl > 0 && rng.chance(0.5) {
            ctrl_lo + rng.below(o.gmin_ctrl)
        } else {
            pick_node(rng)
        }
    };
    for _ in 0..o.vccs {
        let (x, y) = (pick(&mut rng), pick(&mut rng));
        let (c, d) = (ctrl(&mut rng), pick(&mut rng));
        let gm = rng.logu(1e-6, 1e2) * rng.sign();
        let (nx, ny, nc, nd) = (b.node(x), b.node(y), b.node(c), b.node(d));
        b.add(nx, nc, gm, false);
        b.add(nx, nd, -gm, false);
        b.add(ny, nc, -gm, false);
        b.add(ny, nd, gm, false);
    }
    for _ in 0..o.diodes {
        let (x, y) = (pick_node(&mut rng), pick(&mut rng));
        if x != y {
            let g = rng.logu(1e-12, 1e2);
            b.conductance(x, y, g, true);
        }
    }
    for _ in 0..o.bcur {
        let (x, y) = (pick_node(&mut rng), pick(&mut rng));
        let m = 1 + rng.below(3);
        for _ in 0..m {
            let c = ctrl(&mut rng);
            let d = rng.logu(1e-6, 1e3) * rng.sign();
            let (nx, ny, nc) = (b.node(x), b.node(y), b.node(c));
            b.add(nx, nc, d, true);
            b.add(ny, nc, -d, true);
        }
    }
    for _ in 0..o.bvolt {
        if let Some((x, y)) = vpair(&mut rng, &mut uf) {
            let k = b.branch();
            b.vbranch(x, y, k);
            let m = 1 + rng.below(3);
            for _ in 0..m {
                let c = ctrl(&mut rng);
                let d = rng.logu(1e-3, 1e3) * rng.sign();
                let nc = b.node(c);
                b.add(Some(k), nc, -d, true);
            }
        }
    }
    if o.gmin > 0.0 {
        for k in 1..=nodes {
            let nk = b.node(k);
            b.add(nk, nk, o.gmin, false);
        }
    } else {
        // gmin-only nodes still need their gmin
        for k in ctrl_lo..=nodes {
            let nk = b.node(k);
            b.add(nk, nk, 1e-12, false);
        }
    }
    let n = nodes + b.nb;
    b.grow(n);
    let entries: Vec<(u32, u32, f64)> = b.m.iter().map(|(&(r, c), &v)| (r, c, v)).collect();
    let rhs = (0..n).map(|_| rng.logu(1e-3, 10.0) * rng.sign()).collect();
    Mna {
        n,
        entries,
        nonlinear_row: b.nl_r,
        nonlinear_col: b.nl_c,
        rhs,
    }
}

/// A dense-ish random matrix with random structure (not MNA) for fuzzing: diagonal present with
/// probability `pdiag`, off-diagonal density `dens`, values log-uniform with random sign, a random
/// partition.
pub fn random_sparse(n: usize, dens: f64, pdiag: f64, seed: u64) -> Mna {
    let mut rng = Rng(seed ^ 0xfeed_beef_0bad_cafe);
    let mut entries = Vec::new();
    for r in 0..n {
        for c in 0..n {
            let present = if r == c {
                rng.chance(pdiag)
            } else {
                rng.chance(dens)
            };
            if present {
                let v = if rng.chance(0.05) {
                    0.0
                } else {
                    rng.logu(1e-6, 1e6) * rng.sign()
                };
                entries.push((r as u32, c as u32, v));
            }
        }
    }
    let nonlinear_row = (0..n).map(|_| rng.chance(0.3)).collect();
    let nonlinear_col = (0..n).map(|_| rng.chance(0.3)).collect();
    let rhs = (0..n).map(|_| rng.logu(1e-3, 10.0) * rng.sign()).collect();
    Mna {
        n,
        entries,
        nonlinear_row,
        nonlinear_col,
        rhs,
    }
}
