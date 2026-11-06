#![allow(clippy::disallowed_methods)]
//! Seeded random-circuit generator.
//!
//! Emits LTspice netlist text (so generated circuits also exercise the front end): connected,
//! every node with a DC path to ground, no V/L loops, no I/C cutsets (rules in [`validity`]).
//!
//! **Reproducibility contract:** `generate(seed, cfg)` is a pure function of `(seed, cfg,
//! GEN_VERSION)`. The generator uses only integer arithmetic and exact decimal values for
//! everything that reaches the text, so the output is identical on every platform. Any change
//! that alters the text for an existing (seed, config) bumps [`GEN_VERSION`]; the netlist
//! header records version, seed and the config hash.

pub mod expr;
pub mod netlist;
pub mod num;
pub mod rng;
mod topo;
pub mod validity;

pub use expr::OpSet;
pub use netlist::{Kind, Netlist};
pub use num::NumStyle;
pub use validity::{CheckOpts, Violation};

/// Bumped whenever the text generated for an existing (seed, config) changes.
pub const GEN_VERSION: u32 = 1;

/// Element kinds the generator may use (restrict to what the engine supports).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceSet {
    pub r: bool,
    pub c: bool,
    pub l: bool,
    pub k: bool,
    pub v: bool,
    pub i: bool,
    pub e: bool,
    pub f: bool,
    pub g: bool,
    pub h: bool,
    pub b: bool,
    pub d: bool,
    pub s: bool,
    /// MOSFET level 1 (bench topology only).
    pub m: bool,
    /// BJT (bench topology only).
    pub q: bool,
}

impl DeviceSet {
    /// The M0 set: R C L K V I E F G H B D S.
    pub fn m0() -> DeviceSet {
        DeviceSet::parse("RCLKVIEFGHBDS").expect("valid")
    }

    /// Linear elements only.
    pub fn linear() -> DeviceSet {
        DeviceSet::parse("RCLKVIEFGH").expect("valid")
    }

    /// From element letters, e.g. `"RCLV"` (case-insensitive). `V` is always required.
    pub fn parse(s: &str) -> Result<DeviceSet, String> {
        let mut d = DeviceSet {
            r: false,
            c: false,
            l: false,
            k: false,
            v: false,
            i: false,
            e: false,
            f: false,
            g: false,
            h: false,
            b: false,
            d: false,
            s: false,
            m: false,
            q: false,
        };
        for ch in s.chars() {
            match ch.to_ascii_uppercase() {
                'R' => d.r = true,
                'C' => d.c = true,
                'L' => d.l = true,
                'K' => d.k = true,
                'V' => d.v = true,
                'I' => d.i = true,
                'E' => d.e = true,
                'F' => d.f = true,
                'G' => d.g = true,
                'H' => d.h = true,
                'B' => d.b = true,
                'D' => d.d = true,
                'S' => d.s = true,
                'M' => d.m = true,
                'Q' => d.q = true,
                ',' | ' ' => {}
                other => return Err(format!("unknown element letter {other:?}")),
            }
        }
        if !d.v || !d.r {
            return Err("the device set needs at least R and V".into());
        }
        Ok(d)
    }

    pub fn letters(&self) -> String {
        let all = [
            (self.r, 'R'),
            (self.c, 'C'),
            (self.l, 'L'),
            (self.k, 'K'),
            (self.v, 'V'),
            (self.i, 'I'),
            (self.e, 'E'),
            (self.f, 'F'),
            (self.g, 'G'),
            (self.h, 'H'),
            (self.b, 'B'),
            (self.d, 'D'),
            (self.s, 'S'),
            (self.m, 'M'),
            (self.q, 'Q'),
        ];
        all.iter().filter(|x| x.0).map(|x| x.1).collect()
    }

    pub fn allows(&self, k: Kind) -> bool {
        match k {
            Kind::R => self.r,
            Kind::C => self.c,
            Kind::L => self.l,
            Kind::K => self.k,
            Kind::V => self.v,
            Kind::I => self.i,
            Kind::E => self.e,
            Kind::F => self.f,
            Kind::G => self.g,
            Kind::H => self.h,
            Kind::Bv | Kind::Bi => self.b,
            Kind::D => self.d,
            Kind::S => self.s,
            Kind::M => self.m,
            Kind::Q => self.q,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topology {
    /// RLC ladder driven by one source.
    Ladder,
    /// Random graph: conductive spanning tree plus random extra elements. Meant for small
    /// circuits (M0: 3-12 nodes): only the linearized DC matrix is checked, so at hundreds of
    /// nodes the random stack of diodes, switches, B expressions and controlled-source gain
    /// chains with unrelated 1-99 V sources usually has no operating point (LTspice fails too,
    /// testgen notes 2026-10-09). Use [`Topology::Bench`] for large circuits.
    Graph,
    /// Diode/switch converters: buck, boost, inverting buck-boost, flyback, voltage doubler,
    /// bridge rectifier (optionally closed-loop with a B-source PWM).
    Converter,
    /// B sources with random expression trees driving RC loads, with feedback.
    Behavioral,
    /// Large well-posed benchmark circuit (not in [`Topology::ALL`]; select it explicitly):
    /// AC-coupled, locally biased MOS/BJT/RLC/diode stages from a DC rail tree and bounded
    /// sources, grown to `GenConfig::elems` elements.
    Bench,
}

impl Topology {
    pub const ALL: [Topology; 4] = [
        Topology::Ladder,
        Topology::Graph,
        Topology::Converter,
        Topology::Behavioral,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Topology::Ladder => "ladder",
            Topology::Graph => "graph",
            Topology::Converter => "converter",
            Topology::Behavioral => "behavioral",
            Topology::Bench => "bench",
        }
    }
    pub fn parse(s: &str) -> Option<Topology> {
        Topology::ALL
            .iter()
            .copied()
            .chain([Topology::Bench])
            .find(|t| t.name() == s)
    }
}

/// LTspice integration methods (`.options method=`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    ModTrap,
    Trap,
    Gear,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaveSet {
    pub dc: bool,
    pub pulse: bool,
    pub sin: bool,
    pub pwl: bool,
    pub exp: bool,
    /// Omit trailing waveform arguments sometimes (exercises LTspice defaults, probe F3).
    pub omit_trailing: bool,
}

impl WaveSet {
    pub fn all() -> WaveSet {
        WaveSet {
            dc: true,
            pulse: true,
            sin: true,
            pwl: true,
            exp: true,
            omit_trailing: true,
        }
    }
}

/// Generator knobs. The defaults ([`GenConfig::m0`]) cover the M0 device set.
#[derive(Clone, Debug, PartialEq)]
pub struct GenConfig {
    pub devices: DeviceSet,
    /// One is chosen per seed.
    pub topologies: Vec<Topology>,
    /// Node count range (graph nodes, ladder sections, behavioral blocks).
    pub nodes: (usize, usize),
    /// Extra random elements per node in the graph topology.
    pub density: f64,
    pub waves: WaveSet,
    pub ops: OpSet,
    pub expr_depth: u32,
    /// Raw domain-restricted functions (sqrt/log/pow/... of unrestricted arguments, division by
    /// node voltages) instead of guarded ones. Such circuits may legitimately fail (G1).
    pub domain_edges: bool,
    pub full_parens: bool,
    pub num_styles: Vec<NumStyle>,
    /// Probability of a `.ic` card, and of `uic`.
    pub ic_prob: f64,
    pub uic_prob: f64,
    pub methods: Vec<Method>,
    /// `.meas` count range.
    pub meas: (usize, usize),
    /// `.options plotwinsize=0` (LTspice saves every point; needed for raw comparisons).
    pub plotwinsize0: bool,
    /// `.param` definitions used as expression leaves.
    pub params: bool,
    /// Probability of a non-zero tstart.
    pub tstart_prob: f64,
    pub dc_matrix_check: bool,
    pub max_attempts: u32,
    /// Target element count of the `bench` topology (ignored by the others; spelled in
    /// [`describe`](Self::describe) only when set, so existing config hashes are unchanged).
    pub elems: Option<usize>,
}

impl GenConfig {
    pub fn m0() -> GenConfig {
        GenConfig {
            devices: DeviceSet::m0(),
            topologies: Topology::ALL.to_vec(),
            nodes: (3, 12),
            density: 0.8,
            waves: WaveSet::all(),
            ops: OpSet::full(),
            expr_depth: 4,
            domain_edges: false,
            full_parens: false,
            num_styles: vec![NumStyle::Si, NumStyle::Exp, NumStyle::Plain],
            ic_prob: 0.2,
            uic_prob: 0.1,
            methods: vec![Method::ModTrap, Method::Trap, Method::Gear],
            meas: (2, 5),
            plotwinsize0: true,
            params: true,
            tstart_prob: 0.05,
            dc_matrix_check: true,
            max_attempts: 64,
            elems: None,
        }
    }

    /// The large benchmark preset: `bench` topology with `elems` elements, devices
    /// R C L V I D M Q, no `.ic`/`uic` (every circuit starts from its operating point), no DC
    /// source waveforms.
    pub fn bench(elems: usize) -> GenConfig {
        let mut cfg = GenConfig {
            devices: DeviceSet::parse("RCLVIDMQ").expect("valid"),
            topologies: vec![Topology::Bench],
            ic_prob: 0.0,
            uic_prob: 0.0,
            tstart_prob: 0.0,
            elems: Some(elems),
            ..GenConfig::m0()
        };
        // every source root carries a signal (a DC root would leave its subtree static)
        cfg.waves.dc = false;
        cfg
    }

    /// Stable description of every knob (hashed into the header).
    pub fn describe(&self) -> String {
        let mut d = format!(
            "dev={} topo={} nodes={}-{} dens={} waves={:?} ops={:?} depth={} edges={} parens={} \
             styles={:?} ic={} uic={} methods={:?} meas={}-{} pws0={} params={} tstart={} dcm={} att={}",
            self.devices.letters(),
            self.topologies
                .iter()
                .map(|t| t.name())
                .collect::<Vec<_>>()
                .join(","),
            self.nodes.0,
            self.nodes.1,
            self.density,
            self.waves,
            self.ops,
            self.expr_depth,
            self.domain_edges,
            self.full_parens,
            self.num_styles,
            self.ic_prob,
            self.uic_prob,
            self.methods,
            self.meas.0,
            self.meas.1,
            self.plotwinsize0,
            self.params,
            self.tstart_prob,
            self.dc_matrix_check,
            self.max_attempts
        );
        if let Some(n) = self.elems {
            d.push_str(&format!(" elems={n}"));
        }
        d
    }

    /// FNV-1a 64 of [`describe`](Self::describe).
    pub fn hash(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in self.describe().bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h
    }
}

#[derive(Clone, Debug)]
pub struct Generated {
    pub seed: u64,
    pub topology: Topology,
    pub method: Method,
    /// Retries needed (validity rejections) before this circuit.
    pub attempts: u32,
    pub netlist: Netlist,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GenError {
    pub seed: u64,
    pub last: Vec<Violation>,
}

impl std::fmt::Display for GenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "seed {}: no valid circuit; last violations {:?}",
            self.seed, self.last
        )
    }
}

/// Generate one valid circuit. Pure function of (seed, cfg, GEN_VERSION).
pub fn generate(seed: u64, cfg: &GenConfig) -> Result<Generated, GenError> {
    let mut last = Vec::new();
    for attempt in 0..cfg.max_attempts.max(1) {
        let mut rng = rng::Rng::derive(seed, attempt as u64);
        let (topology, method, mut netlist) = topo::build(&mut rng, cfg);
        let v = validity::check(
            &netlist,
            CheckOpts {
                dc_matrix: cfg.dc_matrix_check,
                no_dangling: true,
            },
        );
        if v.is_empty() {
            netlist.header.insert(
                0,
                format!(
                    "fs-testgen v{GEN_VERSION} seed={seed} cfg={:016x} topology={} attempt={attempt}",
                    cfg.hash(),
                    topology.name()
                ),
            );
            let text = netlist.text();
            return Ok(Generated {
                seed,
                topology,
                method,
                attempts: attempt,
                netlist,
                text,
            });
        }
        last = v;
    }
    Err(GenError { seed, last })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bench_topology_is_valid_deterministic_and_sized() {
        for elems in [200usize, 800] {
            let cfg = GenConfig::bench(elems);
            for seed in 0..6 {
                let g = generate(seed, &cfg).unwrap_or_else(|e| panic!("{e}"));
                assert_eq!(g.text, generate(seed, &cfg).unwrap().text);
                assert_eq!(g.topology, Topology::Bench);
                assert_eq!(g.attempts, 0, "seed {seed}");
                let n = g.netlist.elems.len();
                assert!(n >= elems && n < elems + 20, "{n} elements for {elems}");
                assert!(g.netlist.count(Kind::M) > 0 && g.netlist.count(Kind::Q) > 0);
                assert_eq!(
                    validity::check(&g.netlist, CheckOpts::default()),
                    vec![],
                    "{}",
                    g.text
                );
                assert!(g.text.contains("NMOS(Level=1") && g.text.contains("NPN("));
            }
        }
    }

    #[test]
    fn deterministic() {
        let cfg = GenConfig::m0();
        for seed in 0..200 {
            let a = generate(seed, &cfg).unwrap();
            let b = generate(seed, &cfg).unwrap();
            assert_eq!(a.text, b.text);
        }
    }

    #[test]
    fn all_generated_are_valid_and_restricted() {
        let mut cfg = GenConfig::m0();
        let sets = [
            "RCLKVIEFGHBDS",
            "RCLV",
            "RCLKVIEFGH",
            "RCVIBD",
            "RVS",
            "RLCVDS",
            "RVB",
        ];
        let mut topo_seen = std::collections::BTreeSet::new();
        for set in sets {
            cfg.devices = DeviceSet::parse(set).unwrap();
            for seed in 0..300 {
                let g = generate(seed, &cfg).unwrap_or_else(|e| panic!("{set}: {e}"));
                assert_eq!(
                    validity::check(&g.netlist, CheckOpts::default()),
                    vec![],
                    "{}",
                    g.text
                );
                for e in &g.netlist.elems {
                    assert!(
                        cfg.devices.allows(e.kind),
                        "{set}: {:?} in\n{}",
                        e.kind,
                        g.text
                    );
                }
                assert!(g.text.ends_with(".end\n"));
                assert!(g.text.contains(".tran"));
                topo_seen.insert(g.topology.name());
            }
        }
        assert_eq!(topo_seen.len(), 4, "{topo_seen:?}");
    }

    #[test]
    fn feature_coverage() {
        // Over a few hundred seeds of the M0 config, every element kind, waveform, method and
        // the .ic/uic options appear.
        let cfg = GenConfig::m0();
        let mut kinds = std::collections::BTreeSet::new();
        let mut text = String::new();
        for seed in 0..400 {
            let g = generate(seed, &cfg).unwrap();
            kinds.extend(g.netlist.elems.iter().map(|e| e.kind));
            text.push_str(&g.text.to_ascii_lowercase());
        }
        for k in [
            Kind::R,
            Kind::C,
            Kind::L,
            Kind::K,
            Kind::V,
            Kind::I,
            Kind::E,
            Kind::F,
            Kind::G,
            Kind::H,
            Kind::Bv,
            Kind::Bi,
            Kind::D,
            Kind::S,
        ] {
            assert!(kinds.contains(&k), "kind {k:?} never generated");
        }
        for w in [
            "pulse(",
            "sin(",
            "pwl(",
            "exp(",
            ".ic ",
            " uic",
            "method=trap",
            "method=gear",
            ".param",
            "table(",
            "if(",
            "limit(",
            "**",
            "==",
            "^",
            "atan2(",
        ] {
            assert!(text.contains(w), "{w} never generated");
        }
    }

    #[test]
    fn header_records_seed_and_config() {
        let cfg = GenConfig::m0();
        let g = generate(17, &cfg).unwrap();
        let line = g.text.lines().nth(1).unwrap();
        assert!(
            line.starts_with(&format!(
                "* fs-testgen v{GEN_VERSION} seed=17 cfg={:016x}",
                cfg.hash()
            )),
            "{line}"
        );
        let mut c2 = cfg.clone();
        c2.density = 0.5;
        assert_ne!(cfg.hash(), c2.hash());
    }
}
