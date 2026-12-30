//! The pulses as generators for `fastspice emc` and `fastspice networks`: pins `p n` (floating),
//! parameters `level` (the set voltage in V, linear, 0 = no pulse) and `t0` (start). The files
//! of `fastspice pulses` are another form with one file per level.

use super::{
    CWG_CC, CWG_LR, CWG_RM, CWG_RS1, CWG_RS2, EFT_C, EFT_PULSES, EFT_R, EFT_STD, ESD_RD, ESD_STD,
    SURGE_STD, TEL_CC, TEL_CS, TEL_RM1, TEL_RM2, TEL_RS, cwg_current, cwg_voc_peak_per_volt,
    eft_voltage, num, pulse_points, sample, telecom_voc_peak_per_volt, telecom_vx,
};
use crate::emcnet::{Net, push};
use fs_emi::standards::{iec61000_4_12 as ring12, iec61000_4_18 as dosc};
use fs_libm::{cos, exp, log, sin};
use std::f64::consts::PI;
use std::fmt::Write as _;

pub(crate) fn nets(out: &mut Vec<Net>) {
    out.push(esd("gen_esd_contact", false));
    out.push(esd("gen_esd_air", true));
    out.push(burst("gen_burst_pulse", None, 1));
    out.push(burst("gen_burst_5k", Some(5e3), EFT_PULSES));
    out.push(burst("gen_burst_100k", Some(100e3), EFT_PULSES));
    out.push(surge());
    out.push(telecom("gen_telecom", true));
    out.push(telecom("gen_telecom_line", false));
    for r in ring12::IMPEDANCE {
        out.push(ring(r));
    }
    for (k, name) in [
        "gen_dosc_100k",
        "gen_dosc_1m",
        "gen_dosc_3m",
        "gen_dosc_10m",
        "gen_dosc_30m",
    ]
    .into_iter()
    .enumerate()
    {
        out.push(damped(name, k));
    }
}

/// The unit waveform as a PWL source from `node` to n that starts at t0 (every further time is
/// relative to the point before), and the source `level * gain` times it from `to` to n.
fn source(b: &mut String, pts: &[(f64, f64)], gain: f64, to: &str) {
    let _ = write!(b, "Vu u n PWL(0 0 {{t0}} 0");
    let mut last = 0.0;
    for (i, &(t, v)) in pts.iter().filter(|p| p.0 > 0.0).enumerate() {
        if i % 4 == 0 {
            b.push_str("\n+");
        }
        let _ = write!(b, " +{} {}", num(t - last), num(v));
        last = t;
    }
    b.push_str(")\n");
    push(b, &format!("Eu {to} n u n {{level*{}}}", num(gain)));
}

/// The last time |f| is above 1 % of its peak on a grid of `limit / 20000`.
pub(crate) fn over(f: &dyn Fn(f64) -> f64, limit: f64) -> f64 {
    const N: usize = 20_000;
    let y: Vec<f64> = (0..=N)
        .map(|i| f(limit * i as f64 / N as f64).abs())
        .collect();
    let peak = y.iter().fold(0.0, |a: f64, &b| if b > a { b } else { a });
    let k = y.iter().rposition(|&v| v > 0.01 * peak).unwrap_or(0);
    limit * (k + 1) as f64 / N as f64
}

// ---------------------------------------------------------------------------------------------
// ESD

/// The generator as a circuit: body 150 pF + 330 ohm (6.1 Figure 1) + the strap's inductance, and
/// in parallel a small branch for the first peak (tip and stray capacitance). Lb, Ct, Rt, Lt are
/// our own fit to the current equation of 6.2 and Table 3, into 2 ohm, with the 0.2 ns closing
/// edge below (topology of this kind: Wang et al. 2003, Caniggia and Maradei 2006, of which we
/// know the abstracts only).
const ESD_CB: f64 = 150e-12;
const ESD_LB: f64 = 1.806e-6;
const ESD_CT: f64 = 7.525e-12;
const ESD_RT: f64 = 206.3;
const ESD_LT: f64 = 155e-9;
/// The relay / the spark closes within this time.
const ESD_CLOSE: f64 = 0.2e-9;
/// Air discharge: our own assumption, the standard describes no current for it.
const ESD_CLOSE_AIR: f64 = 1e-9;
/// The body's current falls with 336 ohm x 150 pF = 50 ns; below 1 % of the peak at about 230 ns.
const ESD_LENGTH: f64 = 300e-9;
/// The first peak (Table 3).
const ESD_FRONT: f64 = 0.8e-9;

fn esd(name: &str, air: bool) -> Net {
    let mut b = String::new();
    push(
        &mut b,
        "* n = where the return strap ends (the ground plane). 150 pF, 330 ohm: the standard's. Lb, Ct, Rt, Lt:",
    );
    push(
        &mut b,
        "* own fit to the current into 2 ohm. How well it follows a real generator at other loads is not known.",
    );
    push(
        &mut b,
        "* An uncharged capacitor in series with a step = a charged one, switched at t0.",
    );
    if air {
        push(
            &mut b,
            "* APPROXIMATION: the standard describes no current of an air discharge; here the spark closes in 1 ns",
        );
        push(
            &mut b,
            "* (own assumption). Real sparks vary from one to the next.",
        );
    }
    let close = if air { ESD_CLOSE_AIR } else { ESD_CLOSE };
    source(&mut b, &[(close, 1.0)], 1.0, "s");
    push(&mut b, &format!("Cb s b1 {}", num(ESD_CB)));
    push(&mut b, &format!("Rb b1 b2 {}", num(ESD_RD)));
    push(&mut b, &format!("Lb b2 p {}", num(ESD_LB)));
    push(&mut b, &format!("Ct s c1 {}", num(ESD_CT)));
    push(&mut b, &format!("Rt c1 c2 {}", num(ESD_RT)));
    push(&mut b, &format!("Lt c2 p {}", num(ESD_LT)));
    let summary = if air {
        "ESD generator, air discharge (APPROXIMATION: contact circuit, spark closes in 1 ns)"
    } else {
        "ESD generator, contact discharge, as a circuit: reacts to the load (own fit)"
    };
    // the first peak of the current is twice as sharp as its rise is long
    Net::generator(name, ESD_STD, summary, &[], b, ESD_LENGTH)
        .rising_in(0.5 * ESD_FRONT)
        .corner(close)
}

// ---------------------------------------------------------------------------------------------
// burst

/// The rise time (Table 2). Its points are closer, down to 0.12 ns, but 1/500 of that as the largest step gave the
/// same peaks on 48 boards.
const EFT_FRONT: f64 = 5e-9;

/// `n` pulses at `hz`, or a single one.
pub(crate) fn burst(name: &str, hz: Option<f64>, n: usize) -> Net {
    let f = |t: f64| eft_voltage(t, 1e-3);
    let one = pulse_points(&f, 1e-9, 5e-6);
    let mut b = String::new();
    push(
        &mut b,
        "* level = open-circuit peak; into 50 ohm half of it (Table 2)",
    );
    let (pts, start) = match hz {
        None => (one, 0.0),
        Some(hz) => {
            push(
                &mut b,
                &format!("* one burst of {n} pulses; the 300 ms burst period is not repeated"),
            );
            let mut v = Vec::with_capacity(one.len() * n);
            for k in 0..n {
                let t0 = k as f64 / hz;
                v.extend(one.iter().map(|&(t, y)| (t0 + t, y)));
            }
            (v, (n - 1) as f64 / hz)
        }
    };
    source(&mut b, &pts, 1.0, "x");
    push(&mut b, &format!("Rs x y {}", num(EFT_R)));
    push(&mut b, &format!("Cb y p {}", num(EFT_C)));
    let summary = match hz {
        None => "burst generator, a single 5/50 ns pulse, 50 ohm + 10 nF".to_string(),
        Some(hz) => format!(
            "burst generator, {n} pulses 5/50 ns at {} kHz, 50 ohm + 10 nF",
            hz / 1e3
        ),
    };
    Net::generator(name, EFT_STD, &summary, &[], b, start + over(&f, 2e-6)).corner(EFT_FRONT)
}

// ---------------------------------------------------------------------------------------------
// surge

fn surge() -> Net {
    let mut b = String::new();
    push(
        &mut b,
        "* element values: own fit to Table 2 (see `fastspice pulses`)",
    );
    source(&mut b, &[(1e-9, 1.0)], 1.0 / cwg_voc_peak_per_volt(), "s");
    push(&mut b, &format!("Cc s a {}", num(CWG_CC)));
    push(&mut b, &format!("Rs1 a n {}", num(CWG_RS1)));
    push(&mut b, &format!("Rm a m {}", num(CWG_RM)));
    push(&mut b, &format!("Lr m p {}", num(CWG_LR)));
    push(&mut b, &format!("Rs2 p n {}", num(CWG_RS2)));
    let length = over(&|t| cwg_current(t, true), 2e-3);
    Net::generator(
        "gen_surge",
        SURGE_STD,
        "surge generator 1.2/50 us open, 8/20 us short, 2 ohm; into a shield directly, else through surge_cdn_*",
        &[],
        b,
        length,
    )
    .rising_in(1.2e-6)
}

fn telecom(name: &str, with_rm2: bool) -> Net {
    let mut b = String::new();
    push(
        &mut b,
        "* Rm1, Rm2: the standard's; Cc, Rs, Cs: own fit to Table A.1 (see `fastspice pulses`)",
    );
    source(
        &mut b,
        &[(1e-9, 1.0)],
        1.0 / telecom_voc_peak_per_volt(),
        "s",
    );
    push(&mut b, &format!("Cc s a {}", num(TEL_CC)));
    push(&mut b, &format!("Rs a n {}", num(TEL_RS)));
    let x = if with_rm2 { "x" } else { "p" };
    push(&mut b, &format!("Rm1 a {x} {}", num(TEL_RM1)));
    push(&mut b, &format!("Cs {x} n {}", num(TEL_CS)));
    if with_rm2 {
        push(&mut b, &format!("Rm2 x p {}", num(TEL_RM2)));
    }
    let summary = if with_rm2 {
        "surge generator 10/700 us open, 5/320 us short, 40 ohm"
    } else {
        "surge generator 10/700 us with S1 closed, for surge_cdn_telecom (its 25 ohm per wire replace Rm2)"
    };
    let length = over(&|t| telecom_vx(t, true), 20e-3);
    Net::generator(name, SURGE_STD, summary, &[], b, length).rising_in(5e-6)
}

// ---------------------------------------------------------------------------------------------
// oscillating waves

/// PWL points of an oscillation of frequency `f` that has decayed below 1e-4 after `t_end`:
/// 1e-3 of the peak between the points, at least four intervals per period.
fn wave_points(w: &dyn Fn(f64) -> f64, f: f64, t_end: f64) -> Vec<(f64, f64)> {
    // `sample` starts with 64 intervals: 16 periods at a time
    let piece = 16.0 / f;
    let mut pts: Vec<(f64, f64)> = Vec::new();
    let mut t = 0.0;
    while t < t_end {
        let p = sample(&|x| w(t + x), piece, 1e-3);
        pts.extend(
            p.iter()
                .skip(usize::from(t > 0.0))
                .map(|&(x, v)| (t + x, v)),
        );
        t += piece;
    }
    if let Some(l) = pts.last_mut() {
        l.1 = 0.0;
    }
    pts
}

/// The ring wave (1 - exp(-t/tau1)) exp(-t/tau2) cos(2 pi f t), peak 1.
pub(crate) fn ring_wave(t: f64) -> f64 {
    /// 1 / the first peak of the formula.
    const A: f64 = 1.589_86;
    let (t1, t2) = ring12::TAU_OWN;
    A * (1.0 - exp(-t / t1)) * exp(-t / t2) * cos(2.0 * PI * ring12::FREQ * t)
}

fn ring(r: f64) -> Net {
    let mut b = String::new();
    push(&mut b, "* level = first open-circuit peak");
    let t2 = ring12::TAU_OWN.1;
    source(
        &mut b,
        &wave_points(&ring_wave, ring12::FREQ, t2 * log(1e4)),
        1.0,
        "x",
    );
    push(&mut b, &format!("Rs x p {}", num(r)));
    Net::generator(
        &format!("gen_ring_{r}"),
        ring12::STANDARD,
        &format!("ring wave 0.5 us / 100 kHz behind {r} ohm"),
        &["TAU_OWN"],
        b,
        over(&ring_wave, 10.0 * t2),
    )
    .rising_in(ring12::RISE)
}

/// (phase, 1 / first peak) of the damped waves, same order as the frequencies: solved for the
/// rise time.
const DOSC: [(f64, f64); 5] = [
    (1.2447, 1.0 / 0.98956),
    (0.6985, 1.0 / 0.96454),
    (1.1895, 1.0 / 0.98762),
    (0.9059, 1.0 / 0.97372),
    (0.0724, 1.0 / 0.94948),
];

/// Damped oscillation number `k`, peak 1: exp(-t/t2) sin(wt + phi) - sin(phi) exp(-t/t1). t2 puts
/// one half between the fifth and the tenth peak (3.25 periods after the first).
pub(crate) fn damped_wave(k: usize, t: f64) -> f64 {
    let f = dosc::FREQ[k];
    let (phi, a) = DOSC[k];
    let t1 = damped_rise(k) / 2.5;
    a * (exp(-t / damped_tau(k)) * sin(2.0 * PI * f * t + phi) - sin(phi) * exp(-t / t1))
}

fn damped_rise(k: usize) -> f64 {
    let (slow, fast) = dosc::RISE;
    if k < 2 { slow } else { fast }
}

fn damped_tau(k: usize) -> f64 {
    4.689 / dosc::FREQ[k]
}

fn damped(name: &str, k: usize) -> Net {
    let f = dosc::FREQ[k];
    let (slow, fast) = dosc::IMPEDANCE;
    let r = if k < 2 { slow } else { fast };
    let w = |t: f64| damped_wave(k, t);
    let mut b = String::new();
    push(
        &mut b,
        "* level = first open-circuit peak. Own formula that meets the figures of the standard.",
    );
    push(
        &mut b,
        "* One oscillation; the standard repeats it many times per second.",
    );
    source(
        &mut b,
        &wave_points(&w, f, damped_tau(k) * log(1e4)),
        1.0,
        "x",
    );
    push(&mut b, &format!("Rs x p {}", num(r)));
    Net::generator(
        name,
        dosc::STANDARD,
        &format!(
            "damped oscillation {} MHz behind {r} ohm, one of them",
            f / 1e6
        ),
        &[],
        b,
        over(&w, 10.0 * damped_tau(k)),
    )
    // the rise of the slow waves is far shorter, and the points of the source are there
    .rising_in(0.05 / f)
}
