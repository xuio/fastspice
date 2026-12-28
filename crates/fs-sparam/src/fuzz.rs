//! Random files for the Touchstone reader, shared by the unit tests and
//! `examples/touchstone_fuzz.rs`. One seed = one case; the digest covers everything the case
//! computed, so equal digests on two platforms mean equal results.

use crate::nport::Mode;
use crate::touchstone::{
    Format, ReadLimits, ReadOptions, TwoPortOrder, Version, WriteOptions, read_with, write,
};
use crate::{C64, NPort, NoisePoint};

/// SplitMix64 (public domain, S. Vigna).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    /// Uniform in [-1, 1).
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    /// Mostly ordinary numbers, sometimes any double below 1e300.
    fn number(&mut self) -> f64 {
        if self.chance(95) {
            return self.unit();
        }
        let x = f64::from_bits(self.next());
        if x.abs() < 1e300 { x } else { 0.0 }
    }
}

/// FNV-1a 64.
struct Digest(u64);

impl Digest {
    fn bytes(&mut self, b: &[u8]) {
        for c in b {
            self.0 = (self.0 ^ u64::from(*c)).wrapping_mul(0x100_0000_01b3);
        }
    }
    fn net(&mut self, p: &NPort) {
        for x in p.f().iter().chain(p.z0()) {
            self.bytes(&x.to_bits().to_le_bytes());
        }
        for x in p.s() {
            self.bytes(&x.re.to_bits().to_le_bytes());
            self.bytes(&x.im.to_bits().to_le_bytes());
        }
        for q in p.noise() {
            for x in [q.f, q.nfmin_db, q.gopt.re, q.gopt.im, q.rn] {
                self.bytes(&x.to_bits().to_le_bytes());
            }
        }
    }
}

/// What happened in one case.
#[derive(Clone, Copy, Debug)]
pub struct Outcome {
    pub digest: u64,
    /// Broken variants of the file that the reader still accepted / refused.
    pub accepted: usize,
    pub refused: usize,
}

fn bits(p: &NPort) -> Vec<u64> {
    let s = p.s().iter().flat_map(|x| [x.re, x.im]);
    (p.f().iter().chain(p.z0()).copied().chain(s))
        .map(f64::to_bits)
        .collect()
}

fn network(r: &mut Rng) -> NPort {
    let most = if r.chance(10) { 12 } else { 5 };
    let n = 1 + r.below(most);
    let points = 1 + r.below(5);
    let mut f = Vec::new();
    let mut last = if r.chance(30) {
        0.0
    } else {
        1e6 * (1.0 + r.unit())
    };
    for _ in 0..points {
        f.push(last);
        last += 1.0 + 1e9 * (1.0 + r.unit());
    }
    let one = 50.0 * (1.5 + r.unit());
    let same = r.chance(60);
    let mut z0: Vec<f64> = (0..n)
        .map(|_| if same { one } else { 60.0 * (1.1 + r.unit()) })
        .collect();
    let s = (0..n * n * points)
        .map(|_| C64::new(r.number(), r.number()))
        .collect();
    let mut modes = Vec::new();
    if n >= 2 && r.chance(20) {
        modes = vec![Mode::Diff(1, 0), Mode::Common(1, 0)];
        modes.extend((2..n).map(Mode::Single));
        (z0[0], z0[1]) = (2.0 * one, 0.5 * one);
    }
    let mut p = NPort::new(f, z0, s).expect("valid by construction");
    if !modes.is_empty() {
        p = p.with_modes(modes).expect("valid modes");
    } else if n == 2 && r.chance(50) {
        let t = (0..1 + r.below(3))
            .map(|k| NoisePoint {
                f: 1e5 + 1e8 * k as f64,
                nfmin_db: 2.0 + r.unit(),
                gopt: C64::new(0.6 * r.unit(), 0.6 * r.unit()),
                rn: 30.0 * (1.1 + r.unit()),
            })
            .collect();
        p = p.with_noise(t).expect("valid noise");
    }
    p
}

const WORDS: &[&str] = &[
    "nan",
    "inf",
    "-inf",
    "1e999",
    "-1",
    "0",
    "1e-400",
    "50",
    ",",
    "!",
    "#",
    "[",
    "]",
    "[End]",
    "[Version] 2.0\n",
    "[Version] 2.1\n",
    "[Network Data]\n",
    "[Noise Data]\n",
    "[Number of Ports] 3\n",
    "[Number of Ports] 99999999999999999999999\n",
    "[Number of Frequencies] 10000000\n",
    "[Number of Frequencies] 2\n",
    "[Number of Noise Frequencies] 1\n",
    "[Two-Port Data Order] 12_21\n",
    "[Matrix Format] Lower\n",
    "[Matrix Format] Upper\n",
    "[Reference]\n",
    "[Reference] 50 75\n",
    "[Mixed-Mode Order] D1,2 C1,2\n",
    "[Mixed-Mode Order] D1,2 S1 C9,\n",
    "[Begin Information]\n",
    "[End Information]\n",
    "# GHZ Z MA R 50\n",
    "# HZ H RI R 1\n",
    "# KHZ Y DB R 50 75\n",
    "# MHZ G RI\n",
    "#\n",
    "\r",
    "\r\n",
    "\n",
    "\t",
    "\u{e9}",
    "1.5.2",
    "0x10",
    "1e+3",
    "R",
    "\u{1a}",
];

fn mutate(r: &mut Rng, b: &mut Vec<u8>) {
    let at = r.below(b.len() + 1);
    match r.below(8) {
        0 => b.truncate(at),
        1 => {
            let end = (at + 1 + r.below(40)).min(b.len());
            b.drain(at.min(end)..end);
        }
        2 if at < b.len() => b[at] = r.next() as u8,
        3 => {
            // a piece of the file once more, somewhere else
            let end = (at + 1 + r.below(120)).min(b.len());
            let piece = b[at.min(end)..end].to_vec();
            let to = r.below(b.len() + 1);
            b.splice(to..to, piece);
        }
        4 => {
            // line break to blank or blank to line break
            if let Some(i) = b[at..].iter().position(|c| matches!(c, b'\n' | b' ')) {
                b[at + i] ^= b'\n' ^ b' ';
            }
        }
        _ => {
            let w = WORDS[r.below(WORDS.len())];
            // mostly at the start of a line, where keywords count
            let at = match b[at..].iter().position(|c| *c == b'\n') {
                Some(i) if r.chance(60) => at + i + 1,
                _ => at,
            };
            b.splice(at..at, format!("{w} ").into_bytes());
        }
    }
}

/// Runs one case: writes a random network, checks the read-back bit for bit, then reads broken
/// variants, which must give a valid network or an error, never a panic. Panics on a violation.
pub fn case(seed: u64) -> Outcome {
    let mut r = Rng(seed);
    let mut d = Digest(0xcbf2_9ce4_8422_2325);
    let p = network(&mut r);
    let format = [Format::Ri, Format::Ma, Format::Db][r.below(3)];
    let w = write(
        &p,
        &WriteOptions {
            format,
            version: r.chance(40).then_some(Version::V2),
            comments: vec!["fuzz \u{fc}".into()],
        },
    )
    .expect("a valid network can be written");
    d.bytes(&w.bytes);
    let opt = ReadOptions {
        ports: r.chance(50).then_some(p.n()),
        order: None,
        limits: ReadLimits::default(),
    };
    let back = read_with(&w.bytes, &opt).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
    if format == Format::Ri {
        assert_eq!(bits(&p), bits(&back.net), "seed {seed}");
    }
    assert_eq!(p.modes(), back.net.modes(), "seed {seed}");
    assert_eq!(p.noise().len(), back.net.noise().len(), "seed {seed}");
    d.net(&back.net);

    let (mut accepted, mut refused) = (0, 0);
    for _ in 0..20 {
        let mut b = w.bytes.clone();
        for _ in 0..1 + r.below(4) {
            mutate(&mut r, &mut b);
        }
        let known = if r.chance(80) { p.n() } else { r.below(6) };
        let opt = ReadOptions {
            ports: r.chance(30).then_some(known),
            order: r.chance(20).then_some(TwoPortOrder::O12_21),
            limits: ReadLimits {
                bytes: 1 << 20,
                ports: if r.chance(90) { 100 } else { 1 + r.below(8) },
                points: if r.chance(90) { 1000 } else { 1 + r.below(8) },
            },
        };
        match read_with(&b, &opt) {
            Ok(t) => {
                accepted += 1;
                d.net(&t.net);
                assert!(t.net.n() <= opt.limits.ports && t.net.f().len() <= opt.limits.points);
                let o = WriteOptions::default();
                let again = write(&t.net, &o).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
                let again = read_with(&again.bytes, &ReadOptions::default())
                    .unwrap_or_else(|e| panic!("seed {seed}: {e}"));
                assert_eq!(bits(&t.net), bits(&again.net), "seed {seed}");
            }
            Err(e) => {
                refused += 1;
                d.bytes(&(e.line as u64).to_le_bytes());
            }
        }
    }
    Outcome {
        digest: d.0,
        accepted,
        refused,
    }
}
