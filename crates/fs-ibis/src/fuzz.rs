//! Random files for the reader, the extraction and the checks, shared by the unit tests and
//! `examples/ibis_fuzz.rs`. One seed = one case; the digest covers everything that was computed,
//! so equal digests on two platforms mean equal results.

use crate::check::{CheckOptions, check};
use crate::selfmade::{Contents, Kind, OdtForm, Toy, component, header, model};
use crate::{Corner, Ibis, IbisPart, Limits, PartOptions};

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
    /// In [0, 1).
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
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
    fn num(&mut self, x: f64) {
        // every NaN is the same here
        let x = if x.is_nan() { f64::NAN } else { x };
        self.bytes(&x.to_bits().to_le_bytes());
    }
    fn part(&mut self, p: &IbisPart) {
        if let Some(d) = &p.drive {
            for q in [&d.rise, &d.fall] {
                for v in [&q.t, &q.ku, &q.kd, &q.step] {
                    v.iter().for_each(|x| self.num(*x));
                }
            }
        }
        if let Some(s) = &p.supply_current {
            self.num(s.c_up);
            for c in [&s.rise, &s.fall] {
                for v in [&c.t, &c.i, &c.step] {
                    v.iter().for_each(|x| self.num(*x));
                }
            }
        }
        for f in &p.fits {
            self.num(f.volts);
            self.num(f.dc[0]);
            self.num(f.dc[1]);
        }
    }
}

/// What happened in one case.
#[derive(Clone, Copy, Debug)]
pub struct Outcome {
    pub digest: u64,
    /// Broken variants that were still read as a file / refused.
    pub accepted: usize,
    pub refused: usize,
    /// Models of broken variants that could still be used.
    pub parts: usize,
}

const WORDS: &[&str] = &[
    "NA",
    "nan",
    "1e999",
    "-1",
    "0",
    "1e-400",
    "1M",
    "50K",
    "=",
    "|",
    "[",
    "]",
    "[End]\n",
    "\r",
    "\t",
    "\n",
    "\u{e9}",
    "[Model] M\n",
    "[Model]\n",
    "[Model] Z\nModel_type I/O\n",
    "[Submodel] M_odt\n",
    "[Component] C\n",
    "[Pullup]\n",
    "[Pulldown]\n",
    "[GND Clamp]\n",
    "[POWER Clamp]\n",
    "[Rising Waveform]\n",
    "[Falling Waveform]\n",
    "[Composite Current]\n",
    "[Ramp]\n",
    "dV/dt_r 1/0 1/1n 1/1n\n",
    "R_fixture = 0\n",
    "R_fixture = -50\n",
    "V_fixture = 1e300\n",
    "C_comp 1e300 0 0\n",
    "C_comp -1p 0 0\n",
    "[Comment Char] 1_char\n",
    "[Voltage Range]\n",
    "[Voltage Range] 0 0 0\n",
    "[Add Submodel]\nM_odt All\n",
    "[Driver Schedule]\n",
    "[Define Package Model] P\n",
    "[Number Of Pins] 3\n",
    "[Pin Numbers]\n1\n2\n3\n",
    "[Inductance Matrix] Full_matrix\n",
    "[Bandwidth] 1\n",
    "[Capacitance Matrix] Sparse_matrix\n",
    "[Resistance Matrix] Banded_matrix\n",
    "[Row] 1\n",
    "[Model Selector] S\n",
    "[ISSO PU]\n",
    "[Rgnd] 0 0 0\n",
    "[Rpower] 50 50 50\n",
    "[TTgnd] 1n 1n 1n\n",
    "[Initial Delay]\nV-T 1n 1n 1n\n",
    "Model_type Open_drain\n",
    "Model_type Output_ECL\n",
    "Model_type Series\n",
    "[Receiver Thresholds]\nVth = 1\n",
    "[Model Spec]\nVinh 1 1 1\n",
    "[Diff Pin]\n1 2 NA NA\n",
    "[Pin Mapping]\n1 A B\n",
];

fn mutate(r: &mut Rng, b: &mut Vec<u8>) {
    let at = r.below(b.len() + 1);
    // mostly at the start of a line, where keywords and table rows begin
    let line = |r: &mut Rng, b: &[u8]| match b[at..].iter().position(|c| *c == b'\n') {
        Some(i) if r.chance(70) => at + i + 1,
        _ => at,
    };
    match r.below(8) {
        0 if r.chance(30) => b.truncate(at),
        1 => {
            let end = (at + 1 + r.below(60)).min(b.len());
            b.drain(at.min(end)..end);
        }
        2 if at < b.len() => b[at] = r.next() as u8,
        3 => {
            // some lines once more, somewhere else
            let end = (at + 1 + r.below(2000)).min(b.len());
            let piece = b[at.min(end)..end].to_vec();
            let to = r.below(b.len() + 1);
            b.splice(to..to, piece);
        }
        _ => {
            let w = WORDS[r.below(WORDS.len())];
            let at = line(r, b);
            b.splice(at..at, w.bytes());
        }
    }
}

/// Runs one case: a file of a random circuit must be read and replayed; broken variants must give
/// a report or an error, never a panic. Panics on a violation.
pub fn case(seed: u64) -> Outcome {
    let mut r = Rng(seed);
    let mut d = Digest(0xcbf2_9ce4_8422_2325);
    let base = [Toy::cmos(), Toy::boost(), Toy::open_drain(), Toy::ecl()][r.below(4)];
    let mut f = |x: f64| x * (0.7 + 0.6 * r.unit());
    let t = Toy {
        c: f(base.c),
        kn: f(base.kn),
        kp: f(base.kp),
        delay: f(base.delay),
        on: f(base.on),
        off: f(base.off),
        ..base
    };
    let forms = [OdtForm::InputModel, OdtForm::Submodel, OdtForm::Clamps];
    let o = Contents {
        waveforms: r.below(3),
        composite: r.chance(30),
        isso: r.chance(30),
        odt: r.chance(40).then(|| (forms[r.below(3)], 40.0)),
        length: 1.2e-9,
        row: [20e-12, 40e-12][r.below(2)],
        ..Contents::default()
    };
    let text = format!(
        "{}{}{}[End]\n",
        header("fuzz.ibs"),
        component("C", &["M", "M"]),
        model("M", &t, &o)
    );
    d.bytes(text.as_bytes());
    let file = Ibis::read(text.clone().into_bytes()).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
    let mut p = file
        .part("M", Corner::ALL[r.below(3)], &PartOptions::default())
        .unwrap_or_else(|e| panic!("seed {seed}: {e}"));
    p.replay();
    for q in p.fits.iter().filter(|q| q.used && o.waveforms == 2) {
        // see the test `replay_of_all_kinds` for the ECL-like kind
        let limit = if t.kind == Kind::EclLike { 0.05 } else { 0.02 };
        assert!(
            q.part < limit && q.failed == 0,
            "seed {seed}, {} corner: {q:?}",
            p.corner.name()
        );
    }
    d.part(&p);

    let (mut accepted, mut refused, mut parts) = (0, 0, 0);
    for _ in 0..12 {
        let mut b = text.clone().into_bytes();
        for _ in 0..1 + r.below(4) {
            mutate(&mut r, &mut b);
        }
        let limits = Limits {
            bytes: 1 << 20,
            pins: if r.chance(90) { 100 } else { 1 },
            waveform_rows: if r.chance(90) { 1000 } else { 5 },
            ..Limits::default()
        };
        match Ibis::read_with(b, limits) {
            Ok(f) => {
                accepted += 1;
                if let Ok(mut p) = f.part("M", Corner::ALL[r.below(3)], &PartOptions::default()) {
                    parts += 1;
                    p.replay();
                    d.part(&p);
                }
                let q = check(&f, &CheckOptions::default()).expect("the whole file");
                for n in &q.notes {
                    d.bytes(n.msg.as_bytes());
                    d.bytes(&(n.line as u64).to_le_bytes());
                }
            }
            Err(e) => {
                refused += 1;
                d.bytes(e.to_string().as_bytes());
            }
        }
    }
    Outcome {
        digest: d.0,
        accepted,
        refused,
        parts,
    }
}
