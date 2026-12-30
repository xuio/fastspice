//! `fastspice pulses`: a library of standard immunity test pulses as plain SPICE subcircuit
//! files (`.lib`), usable in any deck with `.lib FILE` + `X1 a b NAME` (fastspice and LTspice;
//! no new netlist commands). Each file is one standard waveform at one test level, built from
//! standard elements only: a PWL source sampled from the standard's ideal waveform behind the
//! generator's source impedance (ESD, EFT), or an RLC combination-wave generator (surge).
//!
//! ```text
//! fastspice pulses list [--json]
//! fastspice pulses write <NAME | all> [--level N] [-o PATH]
//! ```
//!
//! Values: IEC 61000-4-2:2008 (ESD), IEC 61000-4-4:2012 (EFT/burst), IEC 61000-4-5:2014+AMD1:2017
//! (surge, incl. the Annex A 10/700 us telecom generator, whose element values are fastspice's
//! own fit to Tables A.1 / A.2 and Annex E because Figure A.1 prints none); each file cites the
//! clause / table its numbers come from. ISO 7637-2/-3 and
//! ISO 16750-2 (automotive) are not implemented. The text is generated here with fs-libm, so
//! a file has the same bytes on every platform.

use crate::cli::{Comp, Help, Pos, Section, flag, opt};
use fs_libm::{exp, log, pow, sqrt};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// `fastspice pulses --help` (the table the help, completions and hints come from).
pub static HELP: Help = Help {
    name: "pulses",
    summary: "Immunity test pulses (IEC 61000-4-2/-4/-5) as subcircuits",
    usage: &[
        "pulses list [--json]",
        "pulses write NAME|all [--level N] [-o PATH]",
    ],
    about: "Standard immunity test pulses (IEC 61000-4-2 ESD, 61000-4-4 EFT/burst, 61000-4-5 \
            surge incl. the Annex A 10/700 us telecom generator, element values fitted) as \
            plain SPICE subcircuit files: .lib FILE and X1 out 0 <subckt> in any deck \
            (fastspice or LTspice; pins: p = output, n = return). One file per waveform and \
            test level.",
    positionals: &[
        Pos {
            name: "action",
            comp: Comp::Values(&["list", "write"]),
            rest: false,
        },
        Pos {
            name: "pulse",
            comp: Comp::Dyn(pulse_names),
            rest: false,
        },
    ],
    sections: &[
        Section {
            title: "Actions",
            opts: &[
                opt(
                    "list",
                    "",
                    Comp::Flag,
                    "The catalogue: names, levels (kV), calibration load.",
                ),
                opt(
                    "write NAME",
                    "",
                    Comp::Flag,
                    "Every level of NAME into the directory -o PATH (default .; created). \
                     With --level N one file, <subckt>.lib (e.g. esd_contact_l2.lib).",
                ),
                opt(
                    "write all",
                    "",
                    Comp::Flag,
                    "Every level of every pulse into the directory -o PATH.",
                ),
            ],
        },
        Section {
            title: "Options",
            opts: &[
                flag(
                    "--json",
                    "list: the catalogue as JSON (fastspice-pulses-1).",
                ),
                opt(
                    "--level",
                    "N",
                    Comp::Values(&["1", "2", "3", "4"]),
                    "write: one test level (see list).",
                ),
                opt(
                    "-o, --out",
                    "PATH",
                    Comp::File,
                    "write: an existing directory, a file name (with --level), or - for \
                     stdout.",
                ),
            ],
        },
    ],
    examples: &[
        ("pulses list", "Show the catalogue"),
        (
            "pulses write esd-contact --level 2",
            "Write esd_contact_l2.lib to the current directory",
        ),
    ],
    exit_codes: &[
        ("0", "ok"),
        ("2", "usage error (unknown name or level)"),
        ("4", "I/O error"),
    ],
    hidden: false,
    extends: None,
};

/// The pulse names and `all` (completions of `write`).
fn pulse_names() -> Vec<String> {
    CATALOG
        .iter()
        .map(|p| p.name.to_string())
        .chain(std::iter::once("all".to_string()))
        .collect()
}

/// Exit code of a usage error.
pub const EXIT_USAGE: i32 = 2;
/// Exit code of an I/O error (a file could not be written).
pub const EXIT_IO: i32 = 4;

/// Not implemented (no source values available); listed by `pulses list`.
pub const NOT_IMPLEMENTED: &[&str] = &[
    "ISO 7637-2 / ISO 7637-3 automotive transients (pulses 1, 2a, 2b, 3a, 3b)",
    "ISO 16750-2 load dump (pulses 4, 5a, 5b)",
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    /// IEC 61000-4-2 contact-discharge current; `air` = the same waveform at the air levels.
    Esd { air: bool },
    /// IEC 61000-4-4 5/50 ns pulse; `burst_hz` = one burst of pulses at that rate.
    Eft { burst_hz: Option<f64> },
    /// IEC 61000-4-5 1,2/50 - 8/20 us combination wave, optional coupling network.
    Surge { cdn: Cdn },
    /// IEC 61000-4-5 Annex A 10/700 us (open) / 5/320 us (short) telecom generator.
    Telecom,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Cdn {
    None,
    /// line-to-line: 18 uF (Tables 4-6)
    LineLine,
    /// line-to-ground: 10 ohm + 9 uF (Tables 4-6)
    LineGround,
    /// interconnection lines: 40 ohm + 0,5 uF (Table 8)
    Signal,
}

/// One catalogue entry: a standard waveform with its test levels.
#[derive(Debug, Clone, Copy)]
pub struct Pulse {
    pub name: &'static str,
    /// (level, set voltage in kV)
    pub levels: &'static [(u8, f64)],
    pub standard: &'static str,
    pub summary: &'static str,
    /// the calibration load the standard specifies the waveform on
    pub load: &'static str,
    /// true when the standard defines no waveform for this case and the file is a stated
    /// approximation (ESD air discharge)
    pub approximation: bool,
    kind: Kind,
}

const ESD_CONTACT: &[(u8, f64)] = &[(1, 2.0), (2, 4.0), (3, 6.0), (4, 8.0)];
const ESD_AIR: &[(u8, f64)] = &[(1, 2.0), (2, 4.0), (3, 8.0), (4, 15.0)];
const EFT_POWER: &[(u8, f64)] = &[(1, 0.5), (2, 1.0), (3, 2.0), (4, 4.0)];
const EFT_SIGNAL: &[(u8, f64)] = &[(1, 0.25), (2, 0.5), (3, 1.0), (4, 2.0)];
const SURGE_LG: &[(u8, f64)] = &[(1, 0.5), (2, 1.0), (3, 2.0), (4, 4.0)];
const SURGE_LL: &[(u8, f64)] = &[(2, 0.5), (3, 1.0), (4, 2.0)];

const ESD_STD: &str = "IEC 61000-4-2:2008";
const EFT_STD: &str = "IEC 61000-4-4:2012";
const SURGE_STD: &str = "IEC 61000-4-5:2014+AMD1:2017";

/// The catalogue, in `list` order.
pub const CATALOG: &[Pulse] = &[
    Pulse {
        name: "esd-contact",
        levels: ESD_CONTACT,
        standard: ESD_STD,
        summary: "ESD contact discharge current (6.2 Figure 2 ideal waveform, Table 3), 330 ohm source",
        load: "2 ohm current target",
        approximation: false,
        kind: Kind::Esd { air: false },
    },
    Pulse {
        name: "esd-air",
        levels: ESD_AIR,
        standard: ESD_STD,
        summary: "ESD air-discharge levels: the contact waveform scaled to the air voltage (APPROXIMATION: the standard defines no air-discharge current)",
        load: "2 ohm current target",
        approximation: true,
        kind: Kind::Esd { air: true },
    },
    Pulse {
        name: "eft-pulse-power",
        levels: EFT_POWER,
        standard: EFT_STD,
        summary: "single EFT 5/50 ns pulse, power/PE port levels, 50 ohm + 10 nF source",
        load: "50 ohm or 1000 ohm",
        approximation: false,
        kind: Kind::Eft { burst_hz: None },
    },
    Pulse {
        name: "eft-pulse-signal",
        levels: EFT_SIGNAL,
        standard: EFT_STD,
        summary: "single EFT 5/50 ns pulse, signal/control port levels, 50 ohm + 10 nF source",
        load: "50 ohm or 1000 ohm",
        approximation: false,
        kind: Kind::Eft { burst_hz: None },
    },
    Pulse {
        name: "eft-power-5k",
        levels: EFT_POWER,
        standard: EFT_STD,
        summary: "one EFT burst (75 pulses at 5 kHz, 15 ms), power/PE port levels",
        load: "50 ohm or 1000 ohm",
        approximation: false,
        kind: Kind::Eft {
            burst_hz: Some(5e3),
        },
    },
    Pulse {
        name: "eft-power-100k",
        levels: EFT_POWER,
        standard: EFT_STD,
        summary: "one EFT burst (75 pulses at 100 kHz, 0.75 ms), power/PE port levels",
        load: "50 ohm or 1000 ohm",
        approximation: false,
        kind: Kind::Eft {
            burst_hz: Some(100e3),
        },
    },
    Pulse {
        name: "eft-signal-5k",
        levels: EFT_SIGNAL,
        standard: EFT_STD,
        summary: "one EFT burst (75 pulses at 5 kHz, 15 ms), signal/control port levels",
        load: "50 ohm or 1000 ohm",
        approximation: false,
        kind: Kind::Eft {
            burst_hz: Some(5e3),
        },
    },
    Pulse {
        name: "eft-signal-100k",
        levels: EFT_SIGNAL,
        standard: EFT_STD,
        summary: "one EFT burst (75 pulses at 100 kHz, 0.75 ms), signal/control port levels",
        load: "50 ohm or 1000 ohm",
        approximation: false,
        kind: Kind::Eft {
            burst_hz: Some(100e3),
        },
    },
    Pulse {
        name: "surge-cwg",
        levels: SURGE_LG,
        standard: SURGE_STD,
        summary: "combination wave generator: 1.2/50 us open-circuit voltage, 8/20 us short-circuit current, 2 ohm effective",
        load: "open circuit (voltage) and short circuit (current)",
        approximation: false,
        kind: Kind::Surge { cdn: Cdn::None },
    },
    Pulse {
        name: "surge-cdn-ll",
        levels: SURGE_LL,
        standard: SURGE_STD,
        summary: "surge line-to-line through the CDN coupling capacitor 18 uF",
        load: "open circuit and short circuit at the EUT port",
        approximation: false,
        kind: Kind::Surge { cdn: Cdn::LineLine },
    },
    Pulse {
        name: "surge-cdn-lg",
        levels: SURGE_LG,
        standard: SURGE_STD,
        summary: "surge line-to-ground through the CDN coupling network 10 ohm + 9 uF",
        load: "open circuit and short circuit at the EUT port",
        approximation: false,
        kind: Kind::Surge {
            cdn: Cdn::LineGround,
        },
    },
    Pulse {
        name: "surge-cdn-signal",
        levels: SURGE_LG,
        standard: SURGE_STD,
        summary: "surge on interconnection lines through 40 ohm + 0.5 uF (levels = generator settings)",
        load: "open circuit and short circuit at the EUT port",
        approximation: false,
        kind: Kind::Surge { cdn: Cdn::Signal },
    },
    Pulse {
        name: "surge-telecom",
        levels: SURGE_LG,
        standard: SURGE_STD,
        summary: "Annex A 10/700 us generator (outdoor symmetrical telecom lines): 10/700 us open-circuit voltage, 5/320 us short-circuit current, 40 ohm effective; element values FITTED (not from Figure A.1)",
        load: "open circuit (voltage) and short circuit (current)",
        approximation: false,
        kind: Kind::Telecom,
    },
];

/// The catalogue entry called `name`.
pub fn find(name: &str) -> Option<&'static Pulse> {
    CATALOG.iter().find(|p| p.name == name)
}

impl Pulse {
    /// The set voltage in kV of `level`, if the pulse has that level.
    pub fn kv(&self, level: u8) -> Option<f64> {
        self.levels.iter().find(|l| l.0 == level).map(|l| l.1)
    }

    /// The subcircuit (and file stem) name of `level`, e.g. `esd_contact_l2`.
    pub fn subckt(&self, level: u8) -> String {
        format!("{}_l{level}", self.name.replace('-', "_"))
    }

    /// The `.lib` text of `level` (None: no such level).
    pub fn lib_text(&self, level: u8) -> Option<String> {
        let kv = self.kv(level)?;
        let mut s = String::new();
        let sub = self.subckt(level);
        let _ = writeln!(
            s,
            "* fastspice pulse library: {} level {level} ({} kV), {}",
            self.name,
            fmt_kv(kv),
            self.standard
        );
        let _ = writeln!(s, "* {}", self.summary);
        let _ = writeln!(s, "* calibration load: {}", self.load);
        let _ = writeln!(
            s,
            "* use: .lib {sub}.lib  +  X1 out 0 {sub}  (pins: p = output, n = return; swap for negative polarity)"
        );
        match self.kind {
            Kind::Esd { air } => esd_lib(&mut s, &sub, kv, air),
            Kind::Eft { burst_hz } => eft_lib(&mut s, &sub, kv, burst_hz),
            Kind::Surge { cdn } => surge_lib(&mut s, &sub, kv, cdn),
            Kind::Telecom => telecom_lib(&mut s, &sub, kv),
        }
        Some(s)
    }
}

fn fmt_kv(kv: f64) -> String {
    format!("{kv}")
}

// ---------------------------------------------------------------------------------------------
// waveforms

/// The normalised Heidler-type term shared by the ideal waveforms of IEC 61000-4-2 (6.2),
/// 61000-4-4 (6.2.2) and 61000-4-5 (Annex E): (t/tau1)^n / (1 + (t/tau1)^n) * exp(-t/tau2).
fn heidler(t: f64, tau1: f64, tau2: f64, n: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    let x = pow(t / tau1, n);
    x / (1.0 + x) * exp(-t / tau2)
}

/// The peak-correction factor k = exp(-(tau1/tau2) * (n*tau2/tau1)^(1/n)) of those equations.
fn heidler_k(tau1: f64, tau2: f64, n: f64) -> f64 {
    exp(-(tau1 / tau2) * pow(n * tau2 / tau1, 1.0 / n))
}

/// IEC 61000-4-2:2008 6.2 Figure 2: the ideal contact-discharge current in A at `kv` (the
/// constants are given at 4 kV and scale linearly with the level).
pub fn esd_current(t: f64, kv: f64) -> f64 {
    const TAU1: f64 = 1.1e-9;
    const TAU2: f64 = 2e-9;
    const TAU3: f64 = 12e-9;
    const TAU4: f64 = 37e-9;
    const I1: f64 = 16.6;
    const I2: f64 = 9.3;
    const N: f64 = 1.8;
    let k1 = heidler_k(TAU1, TAU2, N);
    let k2 = heidler_k(TAU3, TAU4, N);
    let s = kv / 4.0;
    s * (I1 / k1 * heidler(t, TAU1, TAU2, N) + I2 / k2 * heidler(t, TAU3, TAU4, N))
}

/// IEC 61000-4-4:2012 6.2.2: the ideal 5/50 ns open-circuit pulse in V at peak `kv` kV.
pub fn eft_voltage(t: f64, kv: f64) -> f64 {
    const TAU1: f64 = 3.5e-9;
    const TAU2: f64 = 51e-9;
    const V1: f64 = 0.92;
    const N: f64 = 1.8;
    kv * 1e3 * V1 / heidler_k(TAU1, TAU2, N) * heidler(t, TAU1, TAU2, N)
}

/// PWL points of `f` on [0, t_end]: interval bisection until the linear interpolation is
/// within `tol` (absolute) at the quarter, half and three-quarter points of every interval;
/// deterministic (the same points on every platform: fs-libm).
fn sample(f: &dyn Fn(f64) -> f64, t_end: f64, tol: f64) -> Vec<(f64, f64)> {
    const INITIAL: usize = 64;
    const MIN_DT_REL: f64 = 1e-7;
    let mut pts = vec![(0.0, f(0.0))];
    let mut stack: Vec<(f64, f64, f64, f64)> = Vec::new();
    for i in (0..INITIAL).rev() {
        let a = t_end * i as f64 / INITIAL as f64;
        let b = t_end * (i + 1) as f64 / INITIAL as f64;
        stack.push((a, f(a), b, f(b)));
    }
    while let Some((a, fa, b, fb)) = stack.pop() {
        let ok = b - a <= t_end * MIN_DT_REL
            || [0.25, 0.5, 0.75].iter().all(|q| {
                let t = a + q * (b - a);
                (f(t) - (fa + q * (fb - fa))).abs() <= tol
            });
        if ok {
            pts.push((b, fb));
        } else {
            let m = 0.5 * (a + b);
            let fm = f(m);
            stack.push((m, fm, b, fb));
            stack.push((a, fa, m, fm));
        }
    }
    pts
}

/// The end of a pulse that decays after its peak: the first multiple of `dt` after `t_peak`
/// where |f| <= `rel` * peak (searched up to `limit`).
fn decay_end(f: &dyn Fn(f64) -> f64, peak: f64, dt: f64, rel: f64, limit: f64) -> f64 {
    let mut t = dt;
    let mut seen_peak = false;
    while t < limit {
        let v = f(t).abs();
        if v >= 0.5 * peak {
            seen_peak = true;
        }
        if seen_peak && v <= rel * peak {
            return t;
        }
        t += dt;
    }
    limit
}

/// Peak of `f` on a uniform grid of `n` points over [0, t_end] (for tolerances / cut-offs).
pub(crate) fn grid_peak(f: &dyn Fn(f64) -> f64, t_end: f64, n: usize) -> f64 {
    (0..=n)
        .map(|i| f(t_end * i as f64 / n as f64).abs())
        .fold(0.0, |a, b| if a > b { a } else { b })
}

/// Relative PWL interpolation tolerance (of the peak).
const PWL_TOL: f64 = 1e-3;
/// A pulse ends where it has decayed below this fraction of its peak (then exactly 0).
const PWL_END: f64 = 1e-4;

/// One pulse as PWL points: sampled, then the final point forced to 0.
pub(crate) fn pulse_points(f: &dyn Fn(f64) -> f64, dt_search: f64, limit: f64) -> Vec<(f64, f64)> {
    let peak = grid_peak(f, limit, 20000);
    let t_end = decay_end(f, peak, dt_search, PWL_END, limit);
    let mut pts = sample(f, t_end, PWL_TOL * peak);
    if let Some(last) = pts.last_mut() {
        last.1 = 0.0;
    }
    pts
}

/// A number as SPICE text, rounded to 7 significant digits: plain decimal in [1e-3, 1e6),
/// else `1.5e-9` style (mantissa zeros trimmed).
pub(crate) fn num(x: f64) -> String {
    num_digits(x, 6)
}

/// [`num`] with `frac` digits after the first (PWL times: 12 significant digits, so that the
/// sub-ns steps of a pulse 15 ms into a burst stay distinct).
fn num_digits(x: f64, frac: usize) -> String {
    if x == 0.0 {
        return "0".into();
    }
    let s = format!("{x:.frac$e}");
    let r: f64 = s.parse().unwrap_or(x);
    if (1e-3..1e6).contains(&r.abs()) {
        return format!("{r}");
    }
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let m = if m.contains('.') {
        m.trim_end_matches('0').trim_end_matches('.')
    } else {
        m
    };
    if e == "0" {
        m.to_string()
    } else {
        format!("{m}e{e}")
    }
}

/// `NAME P N PWL(...)` with 4 pairs per continuation line.
fn write_pwl(s: &mut String, elem: &str, pts: &[(f64, f64)]) {
    let _ = write!(s, "{elem} PWL(");
    for (i, (t, v)) in pts.iter().enumerate() {
        if i % 4 == 0 {
            s.push_str("\n+");
        }
        let _ = write!(s, " {} {}", num_digits(*t, 11), num(*v));
    }
    s.push_str(" )\n");
}

// ---------------------------------------------------------------------------------------------
// ESD

/// The source resistance R_d of IEC 61000-4-2 6.1 Figure 1 (NOTE values).
const ESD_RD: f64 = 330.0;
/// The current target the Table 3 current is specified into (Annex B, <= 2.1 ohm; nominal 2).
const ESD_TARGET: f64 = 2.0;

fn esd_lib(s: &mut String, sub: &str, kv: f64, air: bool) {
    s.push_str(
        "* IEC 61000-4-2:2008 6.2 Figure 2 ideal current (tau 1.1/2/12/37 ns, I1 16.6 A, I2 9.3 A at 4 kV,\n\
         * n 1.8; scaled linearly); Table 3 limits: peak +-15 %, t_r 0.8 ns +-25 %, I@30/60 ns +-30 %.\n\
         * Source: Thevenin PWL behind R_d = 330 ohm (6.1 Figure 1 NOTE), scaled so that the current into\n\
         * the 2 ohm target (Annex B) is the ideal one. The electrode voltage into high-impedance loads\n\
         * is not modelled (the standard calibrates only the target current).\n",
    );
    if air {
        s.push_str(
            "* APPROXIMATION: IEC 61000-4-2 specifies no air-discharge current waveform; this is the\n\
             * contact-mode waveform at the air test voltage (Table 1 air levels).\n",
        );
    }
    let f = |t: f64| esd_current(t, kv) * (ESD_RD + ESD_TARGET);
    let pts = pulse_points(&f, 1e-9, 2e-6);
    let _ = writeln!(s, ".subckt {sub} p n");
    write_pwl(s, "V1 x n", &pts);
    let _ = writeln!(s, "Rd x p {}", num(ESD_RD));
    let _ = writeln!(s, ".ends {sub}");
}

// ---------------------------------------------------------------------------------------------
// EFT / burst

/// IEC 61000-4-4 6.2: effective output impedance and DC blocking capacitor.
pub(crate) const EFT_R: f64 = 50.0;
pub(crate) const EFT_C: f64 = 10e-9;
/// Pulses per burst: 15 ms at 5 kHz = 0.75 ms at 100 kHz = 75 (6.2.2 burst durations).
pub(crate) const EFT_PULSES: usize = 75;

fn eft_lib(s: &mut String, sub: &str, kv: f64, burst_hz: Option<f64>) {
    s.push_str(
        "* IEC 61000-4-4:2012 6.2.2 ideal 5/50 ns pulse (tau1 3.5 ns, tau2 51 ns, v1 0.92, n 1.8) as the\n\
         * open-circuit voltage, behind the 50 ohm output impedance and the 10 nF DC blocking capacitor\n\
         * (6.2). Table 2 / 6.2.2: into 50 ohm V_p = 0.5 x V_open +-10 %, t_r 5 +-1.5 ns, t_w 50 +-15 ns;\n\
         * into 1000 ohm V_p = V_open x 1000/1050 +-20 %, t_w 50 ns -15/+100 ns.\n",
    );
    let f = |t: f64| eft_voltage(t, kv);
    let one = pulse_points(&f, 1e-9, 5e-6);
    let pts: Vec<(f64, f64)> = match burst_hz {
        None => one,
        Some(hz) => {
            let _ = writeln!(
                s,
                "* One burst: {EFT_PULSES} pulses every {} s (burst duration 15 ms at 5 kHz, 0.75 ms at 100 kHz;\n\
                 * the 300 ms burst period is not repeated: one burst per file).",
                num(1.0 / hz)
            );
            let period = 1.0 / hz;
            let mut v = Vec::with_capacity(one.len() * EFT_PULSES);
            for k in 0..EFT_PULSES {
                // each pulse keeps its own (start, 0) point: the source is 0 between pulses
                let t0 = k as f64 * period;
                v.extend(one.iter().map(|&(t, y)| (t0 + t, y)));
            }
            v
        }
    };
    let _ = writeln!(s, ".subckt {sub} p n");
    write_pwl(s, "V1 x n", &pts);
    let _ = writeln!(s, "Rs x y {}", num(EFT_R));
    let _ = writeln!(s, "Cb y p {}", num(EFT_C));
    let _ = writeln!(s, ".ends {sub}");
}

// ---------------------------------------------------------------------------------------------
// Surge (combination wave)

/// Combination-wave generator elements (energy storage Cc with the duration resistor Rs1 in
/// parallel, series Rm and the rise-time inductor Lr, Rs2 across the output). The values are
/// fastspice's own fit to 61000-4-5 Table 2: the times, the 2 ohm effective impedance (6.2) and
/// the back swing of the current (at most 30 % of the peak), of the bare generator AND through
/// the 18 uF line-to-line coupling capacitor (Tables 5, 6), as far from every edge as this
/// circuit gets: 78 % of a tolerance at most. Up to version 1.1.0 the current swung back by 37 %,
/// through 18 uF by 49 %. Not values from the standard.
pub const CWG_CC: f64 = 8.89e-6;
pub const CWG_RS1: f64 = 15.3;
pub const CWG_RM: f64 = 1.113;
pub const CWG_LR: f64 = 9.42e-6;
pub const CWG_RS2: f64 = 19.6;

/// The poles of the generator with Cc charged to 1 V at t = 0 and `r_series` in the inductor
/// branch (Rm + Rs2 open circuit, Rm short circuit): s = -alpha +- sqrt(alpha^2 - w0^2).
enum Poles {
    /// two real poles s1 > s2
    Real(f64, f64),
    /// -alpha +- j w
    Complex(f64, f64),
}

fn cwg_poles(r_series: f64) -> Poles {
    let a = 1.0 / (CWG_RS1 * CWG_CC);
    let b = r_series / CWG_LR;
    let half_tr = -0.5 * (a + b);
    let det = a * b + 1.0 / (CWG_LR * CWG_CC);
    let disc = half_tr * half_tr - det;
    if disc > 0.0 {
        let r = sqrt(disc);
        Poles::Real(half_tr + r, half_tr - r)
    } else {
        Poles::Complex(-half_tr, sqrt(-disc))
    }
}

/// The inductor current per volt of charge (closed form, i(0) = 0, i'(0) = 1/L): open circuit
/// (`open`, through Rm + Rs2; the output voltage is Rs2 * i) or short circuit (through Rm).
pub fn cwg_current(t: f64, open: bool) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    match cwg_poles(if open { CWG_RM + CWG_RS2 } else { CWG_RM }) {
        Poles::Real(s1, s2) => (exp(s1 * t) - exp(s2 * t)) / (CWG_LR * (s1 - s2)),
        Poles::Complex(alpha, w) => exp(-alpha * t) * fs_libm::sin(w * t) / (CWG_LR * w),
    }
}

/// The open-circuit voltage peak per volt of charge (closed form: t* = ln(s2/s1)/(s1-s2)).
pub fn cwg_voc_peak_per_volt() -> f64 {
    let Poles::Real(s1, s2) = cwg_poles(CWG_RM + CWG_RS2) else {
        unreachable!("the open-circuit generator is overdamped (test cwg_meets_table_2)")
    };
    let tp = log(s2 / s1) / (s1 - s2);
    CWG_RS2 * cwg_current(tp, true)
}

fn surge_lib(s: &mut String, sub: &str, kv: f64, cdn: Cdn) {
    let v0 = kv * 1e3 / cwg_voc_peak_per_volt();
    s.push_str(
        "* IEC 61000-4-5:2014+AMD1:2017 6.2 combination wave: open-circuit 1.2/50 us (T_f +-30 %, T_d\n\
         * +-20 %), short-circuit 8/20 us (+-20 %), V_oc,peak / I_sc,peak = 2 ohm, peaks +-10 % (Tables 2, 3).\n\
         * Generator: Cc (charged by the step source Vchg: an uncharged Cc in series with a step is a\n\
         * charged Cc switched at t = 0), Rs1, Rm, Lr, Rs2. Element values: fastspice's own fit to the\n\
         * Table 2 times and back swing (<= 30 %), bare and through 18 uF (not from the standard). Floating output.\n",
    );
    let out = if cdn == Cdn::None { "p" } else { "o" };
    match cdn {
        Cdn::None => {}
        Cdn::LineLine => s.push_str(
            "* Coupling: line-to-line CDN capacitor 18 uF (Tables 4-6; I_sc at the EUT port per Table 6).\n",
        ),
        Cdn::LineGround => s.push_str(
            "* Coupling: line-to-ground CDN 10 ohm + 9 uF (Tables 4-6: I_sc = V/12 ohm, T_f 2.5 us +-30 %,\n\
             * T_d 25 us +-30 %).\n",
        ),
        Cdn::Signal => s.push_str(
            "* Coupling: interconnection lines 40 ohm + 0.5 uF (6.3, Table 8: at 4 kV I_sc 87 A +-20 %).\n",
        ),
    }
    let _ = writeln!(s, ".subckt {sub} p n");
    let _ = writeln!(s, "Vchg s n PWL(0 0 1n {})", num(v0));
    let _ = writeln!(s, "Cc s a {}", num(CWG_CC));
    let _ = writeln!(s, "Rs1 a n {}", num(CWG_RS1));
    let _ = writeln!(s, "Rm a m {}", num(CWG_RM));
    let _ = writeln!(s, "Lr m {out} {}", num(CWG_LR));
    let _ = writeln!(s, "Rs2 {out} n {}", num(CWG_RS2));
    match cdn {
        Cdn::None => {}
        Cdn::LineLine => {
            let _ = writeln!(s, "Ccpl o p 18u");
        }
        Cdn::LineGround => {
            let _ = writeln!(s, "Rcpl o c 10");
            let _ = writeln!(s, "Ccpl c p 9u");
        }
        Cdn::Signal => {
            let _ = writeln!(s, "Rcpl o c 40");
            let _ = writeln!(s, "Ccpl c p 0.5u");
        }
    }
    let _ = writeln!(s, ".ends {sub}");
}

// ---------------------------------------------------------------------------------------------
// Surge 10/700 us (IEC 61000-4-5 Annex A)

/// Annex A 10/700 us generator (Figure A.1 topology): the energy-storage capacitor Cc (charged to
/// U, switched at t = 0) with the pulse-duration resistor Rs across it, Rm1 to the node x, the
/// rise-time capacitor Cs from x to the return, Rm2 from x to the output (S1 open). Rm1 = 15 ohm
/// and Rm2 = 25 ohm are the standard's (NOTE A.2.2). Figure A.1 prints NO values for Cc, Rs and
/// Cs: these are fastspice's own least-squares fit to the Table
/// A.1 nominal times (10/700 us open circuit, 5/320 us short circuit), the 40 ohm effective
/// impedance (Table A.2) and the shape of the Annex E E.3 / E.4 reference waveforms. Not values
/// from the standard. The charging resistor Rc only sets the recharge time between surges and is
/// not part of the discharge circuit (the step-source charge replaces U, Rc and the switch).
pub const TEL_CC: f64 = 20.33e-6;
pub const TEL_RS: f64 = 47.81;
pub const TEL_CS: f64 = 0.2143e-6;
pub const TEL_RM1: f64 = 15.0;
pub const TEL_RM2: f64 = 25.0;

/// The two real poles s1 > s2 of the 10/700 generator with conductance `g_load` from x to the
/// return (0: open circuit, 1 / Rm2: short circuit). An RC network: the poles are always real.
fn telecom_poles(g_load: f64) -> (f64, f64) {
    let a11 = -(1.0 / TEL_RS + 1.0 / TEL_RM1) / TEL_CC;
    let a12 = 1.0 / (TEL_RM1 * TEL_CC);
    let a21 = 1.0 / (TEL_RM1 * TEL_CS);
    let a22 = -(1.0 / TEL_RM1 + g_load) / TEL_CS;
    let half_tr = 0.5 * (a11 + a22);
    let det = a11 * a22 - a12 * a21;
    let r = sqrt(half_tr * half_tr - det);
    (half_tr + r, half_tr - r)
}

/// The voltage of the node x per volt of charge (closed form, v(0) = 0, v'(0) = 1 / (Rm1 Cs)):
/// the open-circuit output voltage (`open`), or Rm2 x the short-circuit current.
pub fn telecom_vx(t: f64, open: bool) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    let (s1, s2) = telecom_poles(if open { 0.0 } else { 1.0 / TEL_RM2 });
    (exp(s1 * t) - exp(s2 * t)) / (TEL_RM1 * TEL_CS * (s1 - s2))
}

/// The open-circuit voltage peak per volt of charge (closed form: t* = ln(s2/s1)/(s1-s2)).
pub fn telecom_voc_peak_per_volt() -> f64 {
    let (s1, s2) = telecom_poles(0.0);
    telecom_vx(log(s2 / s1) / (s1 - s2), true)
}

fn telecom_lib(s: &mut String, sub: &str, kv: f64) {
    let v0 = kv * 1e3 / telecom_voc_peak_per_volt();
    s.push_str(
        "* IEC 61000-4-5:2014+AMD1:2017 Annex A 10/700 us generator (outdoor symmetrical telecom lines):\n\
         * open-circuit 10/700 us (T_f +-30 %, T_d +-20 %), short-circuit 5/320 us (+-20 %), Table A.1;\n\
         * V_oc,peak / I_sc,peak = 40 ohm, peaks +-10 % (Table A.2). Topology of Figure A.1 with S1 open:\n\
         * Cc (charged by the step source Vchg), Rs, Rm1 = 15 ohm, Cs, Rm2 = 25 ohm (NOTE A.2.2).\n\
         * Cc, Rs, Cs are FITTED by fastspice to Tables A.1 / A.2 (40 ohm) and the Annex E.3 / E.4\n\
         * waveforms; Figure A.1 prints no values (these are not the standard's). Rc (recharge) is not\n\
         * modelled. Coupling per A.3.1 (S1 closed, external 25 ohm per line) is not included.\n\
         * Floating output.\n",
    );
    let _ = writeln!(s, ".subckt {sub} p n");
    let _ = writeln!(s, "Vchg s n PWL(0 0 1n {})", num(v0));
    let _ = writeln!(s, "Cc s a {}", num(TEL_CC));
    let _ = writeln!(s, "Rs a n {}", num(TEL_RS));
    let _ = writeln!(s, "Rm1 a x {}", num(TEL_RM1));
    let _ = writeln!(s, "Cs x n {}", num(TEL_CS));
    let _ = writeln!(s, "Rm2 x p {}", num(TEL_RM2));
    let _ = writeln!(s, ".ends {sub}");
}

// ---------------------------------------------------------------------------------------------
// waveform parameters (the standards' definitions; tests and the verification use them)

/// Time parameters of a unipolar pulse given as samples (linear interpolation between them):
/// the peak and the crossings of fractions of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaveParams {
    pub peak: f64,
    pub t_peak: f64,
    /// first rising crossings of 10 / 30 / 50 / 90 % of the peak
    pub t10: f64,
    pub t30: f64,
    pub t50: f64,
    pub t90: f64,
    /// first falling crossing of 50 % after the peak (None: the record ends before it)
    pub t50_fall: Option<f64>,
}

impl WaveParams {
    /// 10-90 % rise time.
    pub fn rise_10_90(&self) -> f64 {
        self.t90 - self.t10
    }
    /// 50 %-50 % width.
    pub fn width_50(&self) -> Option<f64> {
        self.t50_fall.map(|f| f - self.t50)
    }
    /// Surge voltage front time T_f = 1.67 x (t90 - t30) (IEC 61000-4-5 Table 2).
    pub fn front_voltage(&self) -> f64 {
        1.67 * (self.t90 - self.t30)
    }
    /// Surge current front time T_f = 1.25 x (t90 - t10) (IEC 61000-4-5 Table 2).
    pub fn front_current(&self) -> f64 {
        1.25 * (self.t90 - self.t10)
    }
}

/// [`WaveParams`] of the samples (t, y); None when there is no positive peak or a crossing is
/// missing (never a guessed number).
pub fn wave_params(t: &[f64], y: &[f64]) -> Option<WaveParams> {
    if t.len() != y.len() || t.len() < 2 {
        return None;
    }
    let (kp, &peak) =
        y.iter().enumerate().fold(
            (0, &f64::NEG_INFINITY),
            |a, b| if b.1 > a.1 { b } else { a },
        );
    if !(peak > 0.0 && peak.is_finite()) {
        return None;
    }
    let rise = |frac: f64| -> Option<f64> {
        let lvl = frac * peak;
        (1..=kp)
            .find(|&k| y[k] >= lvl && y[k - 1] < lvl)
            .map(|k| t[k - 1] + (lvl - y[k - 1]) / (y[k] - y[k - 1]) * (t[k] - t[k - 1]))
    };
    let lvl = 0.5 * peak;
    let t50_fall = (kp + 1..y.len())
        .find(|&k| y[k] < lvl && y[k - 1] >= lvl)
        .map(|k| t[k - 1] + (lvl - y[k - 1]) / (y[k] - y[k - 1]) * (t[k] - t[k - 1]));
    Some(WaveParams {
        peak,
        t_peak: t[kp],
        t10: rise(0.1)?,
        t30: rise(0.3)?,
        t50: rise(0.5)?,
        t90: rise(0.9)?,
        t50_fall,
    })
}

/// The samples linearly interpolated at `x` (clamped to the record).
pub fn interp(t: &[f64], y: &[f64], x: f64) -> f64 {
    match t.iter().position(|&ti| ti >= x) {
        None => *y.last().unwrap_or(&f64::NAN),
        Some(0) => y[0],
        Some(k) => y[k - 1] + (x - t[k - 1]) / (t[k] - t[k - 1]) * (y[k] - y[k - 1]),
    }
}

// ---------------------------------------------------------------------------------------------
// CLI

pub(crate) fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// The `list --json` document (format `fastspice-pulses-1`).
pub fn list_json() -> String {
    let mut o = String::from("{\"format\":\"fastspice-pulses-1\",\"pulses\":[");
    for (i, p) in CATALOG.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        let _ = write!(
            o,
            "{{\"name\":{},\"standard\":{},\"summary\":{},\"load\":{},\"approximation\":{},\"pins\":[\"p\",\"n\"],\"levels\":[",
            json_str(p.name),
            json_str(p.standard),
            json_str(p.summary),
            json_str(p.load),
            p.approximation
        );
        for (j, &(l, kv)) in p.levels.iter().enumerate() {
            if j > 0 {
                o.push(',');
            }
            let _ = write!(
                o,
                "{{\"level\":{l},\"kv\":{},\"subckt\":{}}}",
                fmt_kv(kv),
                json_str(&p.subckt(l))
            );
        }
        o.push_str("]}");
    }
    o.push_str("],\"not_implemented\":[");
    for (i, n) in NOT_IMPLEMENTED.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        o.push_str(&json_str(n));
    }
    o.push_str("]}");
    o
}

fn list_text() -> String {
    let mut o = String::new();
    for p in CATALOG {
        let lv: Vec<String> = p
            .levels
            .iter()
            .map(|&(l, kv)| format!("{l}:{}kV", fmt_kv(kv)))
            .collect();
        let _ = writeln!(o, "{:<17} {:<34} {}", p.name, lv.join(" "), p.standard);
        let _ = writeln!(o, "{:<17} {}", "", p.summary);
        let _ = writeln!(o, "{:<17} load: {}", "", p.load);
    }
    o.push_str("not implemented:\n");
    for n in NOT_IMPLEMENTED {
        let _ = writeln!(o, "  {n}");
    }
    o
}

/// Run `fastspice pulses ARGS` (the arguments after `pulses`): prints stdout / stderr,
/// returns the exit code.
pub fn main(args: &[String]) -> i32 {
    let mut out = String::new();
    let mut err = String::new();
    let code = run(args, &mut out, &mut err);
    print!("{out}");
    crate::cli::eprint(&err);
    code
}

fn usage_err(err: &mut String, m: &str) -> i32 {
    err.push_str(&crate::cli::usage_error("pulses", m));
    EXIT_USAGE
}

/// [`main`] with the outputs as strings (tests, fs-py, embedding). `write ... -o -` puts the
/// file text on `out`; written file paths are listed on `out`, one per line.
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let Some(cmd) = args.first() else {
        out.push_str(&HELP.render(crate::cli::help_width()));
        return 0;
    };
    let rest = &args[1..];
    match cmd.as_str() {
        "-h" | "--help" | "help" => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            0
        }
        "list" => match rest {
            [] => {
                out.push_str(&list_text());
                0
            }
            [j] if j == "--json" => {
                out.push_str(&list_json());
                out.push('\n');
                0
            }
            [x, ..] => usage_err(err, &format!("list: unexpected argument {x:?}")),
        },
        "write" => write_cmd(rest, out, err),
        x => usage_err(
            err,
            &match crate::cli::suggest(x, ["list", "write"]) {
                Some(c) => {
                    format!("unknown action '{x}' (list, write)\n  hint: did you mean '{c}'?")
                }
                None => format!("unknown action '{x}' (list, write)"),
            },
        ),
    }
}

fn write_cmd(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let mut name: Option<&str> = None;
    let mut level: Option<u8> = None;
    let mut path: Option<&str> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--level" => match it.next().map(|v| v.parse::<u8>()) {
                Some(Ok(l)) => level = Some(l),
                _ => return usage_err(err, "--level needs a level number (1-4)"),
            },
            "-o" | "--out" => match it.next() {
                Some(p) => path = Some(p),
                None => return usage_err(err, "-o needs a path"),
            },
            x if x.starts_with('-') && x != "-" => {
                return usage_err(err, &crate::cli::unknown_option(x, HELP.flags()));
            }
            x if name.is_none() => name = Some(x),
            x => return usage_err(err, &format!("write: unexpected argument {x:?}")),
        }
    }
    let Some(name) = name else {
        return usage_err(err, "write: a pulse name is needed (fastspice pulses list)");
    };
    // the (pulse, level) files to write
    let mut jobs: Vec<(&Pulse, u8)> = Vec::new();
    if name == "all" {
        if level.is_some() {
            return usage_err(
                err,
                "write all: --level is not allowed (all levels are written)",
            );
        }
        for p in CATALOG {
            jobs.extend(p.levels.iter().map(|l| (p, l.0)));
        }
    } else {
        let Some(p) = find(name) else {
            return usage_err(
                err,
                &format!("unknown pulse {name:?} (fastspice pulses list)"),
            );
        };
        match level {
            Some(l) if p.kv(l).is_none() => {
                let have: Vec<String> = p.levels.iter().map(|x| x.0.to_string()).collect();
                return usage_err(
                    err,
                    &format!("{name} has no level {l} (levels {})", have.join(", ")),
                );
            }
            Some(l) => jobs.push((p, l)),
            None => jobs.extend(p.levels.iter().map(|l| (p, l.0))),
        }
    }
    let single = level.is_some();
    if path == Some("-") {
        if !single {
            return usage_err(err, "-o - (stdout) needs one file: give --level");
        }
        let (p, l) = jobs[0];
        out.push_str(&p.lib_text(l).unwrap_or_default());
        return 0;
    }
    // single: PATH is a directory (existing) or the file; several: PATH is the directory
    let dir_mode = !single || path.is_none_or(|p| Path::new(p).is_dir());
    let base = PathBuf::from(path.unwrap_or("."));
    if dir_mode
        && !base.as_os_str().is_empty()
        && let Err(e) = std::fs::create_dir_all(&base)
    {
        let _ = writeln!(err, "fastspice pulses: {}: {e}", base.display());
        return EXIT_IO;
    }
    for (p, l) in jobs {
        let file = if dir_mode {
            base.join(format!("{}.lib", p.subckt(l)))
        } else {
            base.clone()
        };
        let text = p.lib_text(l).unwrap_or_default();
        if let Err(e) = std::fs::write(&file, text) {
            let _ = writeln!(err, "fastspice pulses: {}: {e}", file.display());
            return EXIT_IO;
        }
        let _ = writeln!(out, "{}", file.display());
    }
    0
}

pub mod generators;

#[cfg(test)]
mod tests;
