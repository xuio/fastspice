//! IEC 61000-3-2 harmonic current limits (equipment <= 16 A per phase) and their evaluation on
//! the harmonic currents of a settled, whole-cycle window.
//!
//! Every limit and rule here is that of IEC 61000-3-2:2018 + AMD1:2020 + AMD2:2024, with the clause
//! or table named at each item. Nothing is guessed: where the text has no value, the order is
//! reported without a limit (`no_limit`) or the case is reported in a notice.
//!
//! Simulation vs measurement: the standard averages 1.5 s smoothed DFT values (IEC 61000-4-7)
//! over the observation period. A settled simulated waveform repeats every cycle, so every
//! window's DFT is the same and the smoothed values equal their average; the whole-cycle DFT of
//! the settled window stands in for both. The 150 % / 200 % excursion rules of 6.3.3.4 then
//! hold whenever the average rule holds and are not evaluated separately.

/// Highest harmonic order of the standard (3.10 THC, Tables 1..3).
pub const MAX_ORDER: usize = 40;

/// The equipment class (note "Class rules", 5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IecClass {
    A,
    B,
    C,
    D,
}

impl IecClass {
    pub fn parse(s: &str) -> Option<IecClass> {
        match s.trim().to_ascii_uppercase().as_str() {
            "A" => Some(IecClass::A),
            "B" => Some(IecClass::B),
            "C" => Some(IecClass::C),
            "D" => Some(IecClass::D),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            IecClass::A => "A",
            IecClass::B => "B",
            IecClass::C => "C",
            IecClass::D => "D",
        }
    }
}

/// Table 1 (Class A), maximum harmonic current in A (note "Limits", Table 1).
pub fn table1(h: usize) -> Option<f64> {
    match h {
        2 => Some(1.08),
        3 => Some(2.30),
        4 => Some(0.43),
        5 => Some(1.14),
        6 => Some(0.30),
        7 => Some(0.77),
        9 => Some(0.40),
        11 => Some(0.33),
        13 => Some(0.21),
        8..=40 if h % 2 == 0 => Some(0.23 * 8.0 / h as f64),
        15..=39 => Some(0.15 * 15.0 / h as f64),
        _ => None,
    }
}

/// Table 2 (Class C, > 25 W), in % of the fundamental input current (note "Limits", Class C).
/// h3: 27 % (the note's footnote: assumes PF >= 0.90).
pub fn table2_pct(h: usize) -> Option<f64> {
    match h {
        2 => Some(2.0),
        3 => Some(27.0),
        5 => Some(10.0),
        7 => Some(7.0),
        9 => Some(5.0),
        11..=39 if h % 2 == 1 => Some(3.0),
        _ => None,
    }
}

/// Table 3 middle column (Class D, and Class C 5..25 W alternative 1), mA per W.
pub fn table3_ma_per_w(h: usize) -> Option<f64> {
    match h {
        3 => Some(3.4),
        5 => Some(1.9),
        7 => Some(1.0),
        9 => Some(0.5),
        11 => Some(0.35),
        13..=39 if h % 2 == 1 => Some(3.85 / h as f64),
        _ => None,
    }
}

/// Table 3 right column (Class D maximum), A: 3..11 as listed, 13..39 odd "per Table 1".
pub fn table3_amax(h: usize) -> Option<f64> {
    match h {
        3 => Some(2.30),
        5 => Some(1.14),
        7 => Some(0.77),
        9 => Some(0.40),
        11 => Some(0.33),
        13..=39 if h % 2 == 1 => table1(h),
        _ => None,
    }
}

/// Class C 5..25 W alternative 3 (7.4.3 alt 3), % of the fundamental; THD <= 70 % separately.
pub fn class_c_alt3_pct(h: usize) -> Option<f64> {
    match h {
        2 => Some(5.0),
        3 => Some(35.0),
        5 => Some(25.0),
        7 => Some(30.0),
        9 | 11 => Some(20.0),
        _ => None,
    }
}

/// Class C 5..25 W alternative 2 (7.4.3 alt 2), % of the fundamental (plus the waveform rule).
pub fn class_c_alt2_pct(h: usize) -> Option<f64> {
    match h {
        3 => Some(86.0),
        5 => Some(61.0),
        _ => None,
    }
}

/// Verdict of one harmonic order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pass,
    Fail,
    /// Below max(0.6 % of the input current, 5 mA): disregarded (6.3.3.4).
    Ignored,
    /// No limit for this order in the applied table.
    NoLimit,
    /// Orders >= 21 odd above the limit by <= 50 % with POHC <= POHC of the limits (6.3.3.4).
    PohcExempt,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Pass => "pass",
            Status::Fail => "fail",
            Status::Ignored => "ignored",
            Status::NoLimit => "no_limit",
            Status::PohcExempt => "pohc_exempt",
        }
    }
    pub fn passes(self) -> bool {
        self != Status::Fail
    }
}

/// One order of the evaluated table.
#[derive(Debug, Clone, PartialEq)]
pub struct HarmonicVerdict {
    pub order: usize,
    /// RMS harmonic current, A.
    pub current: f64,
    pub limit: Option<f64>,
    /// current / limit.
    pub ratio: Option<f64>,
    /// limit - current, A (negative: over the limit).
    pub margin: Option<f64>,
    pub status: Status,
}

/// One limit set (a table, or one Class C 5..25 W alternative) and its verdict.
#[derive(Debug, Clone, PartialEq)]
pub struct Alternative {
    pub rule: String,
    pub harmonics: Vec<HarmonicVerdict>,
    /// Extra conditions of the set (THD <= 70 %, the waveform rule), name and result.
    pub conditions: Vec<(String, bool)>,
    pub pass: bool,
}

/// The inputs of an evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct IecInput {
    pub class: IecClass,
    /// RMS harmonic currents, index = order (0 = DC, 1 = fundamental), up to [`MAX_ORDER`].
    pub harmonics: Vec<f64>,
    /// RMS input current over the window.
    pub irms: f64,
    /// Active input power used for the class rules, W, and whether it was given (rated /
    /// specified power) or measured.
    pub power: f64,
    pub power_given: bool,
    /// The measured active power (for the +-10 % check of a given Class D power).
    pub measured_power: f64,
    /// Fundamental current for the Class C relative limits (manufacturer value or measured).
    pub i1_ref: f64,
    pub i1_given: bool,
    /// Power factor of the input pair (Class C h3 footnote check).
    pub pf: Option<f64>,
    /// Class C 5..25 W alternative 2 waveform rule result (None: not computable, with reason).
    pub waveform: Result<WaveformCheck, String>,
    /// Fundamental frequency of the window, Hz.
    pub freq: f64,
    /// RMS of the input voltage's fundamental, V (supply check only).
    pub v1: Option<f64>,
}

/// Result of the Class C 5..25 W alternative 2 waveform rule (7.4.3 alt 2, c07-4-3-a2).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaveformCheck {
    /// Worst (latest) angle after the voltage zero crossing at which the current reaches the
    /// 5 % threshold, deg (rule: <= 60).
    pub threshold_angle: f64,
    /// Worst angle of the current peak, deg (rule: <= 65).
    pub peak_angle: f64,
    /// Earliest angle at which the current falls below the threshold again, deg (rule: not
    /// before 90).
    pub fall_angle: f64,
    pub pass: bool,
}

/// The evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct IecReport {
    pub class: IecClass,
    pub power: f64,
    pub power_given: bool,
    pub i1_ref: f64,
    /// THC (A), THD (ratio), POHC (A), definitions 3.10..3.12, all orders (no 0.6 % / 5 mA rule).
    pub thc: f64,
    pub thd: Option<f64>,
    pub pohc: f64,
    /// True when 7.1 exempts the equipment (no limits): pass.
    pub no_limits: bool,
    /// The evaluated limit sets; `chosen` indexes the one reported as the verdict table.
    pub alternatives: Vec<Alternative>,
    pub chosen: Option<usize>,
    pub pass: bool,
    pub notices: Vec<String>,
}

impl IecReport {
    /// The verdict: None when no limit set could be evaluated (e.g. Class C without a resolved
    /// fundamental; `pass` is false then).
    pub fn verdict(&self) -> Option<bool> {
        (self.no_limits || self.chosen.is_some()).then_some(self.pass)
    }
    /// The verdict table (the chosen alternative).
    pub fn table(&self) -> &[HarmonicVerdict] {
        self.chosen
            .map_or(&[][..], |c| &self.alternatives[c].harmonics[..])
    }
    /// The order with the highest current / limit ratio.
    pub fn worst(&self) -> Option<&HarmonicVerdict> {
        let mut w: Option<&HarmonicVerdict> = None;
        for h in self.table() {
            if let Some(r) = h.ratio {
                if h.status != Status::Ignored && w.is_none_or(|b| r > b.ratio.unwrap_or(0.0)) {
                    w = Some(h);
                }
            }
        }
        w
    }
}

fn root_sum_sq(v: impl Iterator<Item = f64>) -> f64 {
    v.map(|x| x * x).sum::<f64>().sqrt()
}

/// Evaluates one limit set: `limit(h)` in A for orders 2..=40.
fn evaluate_set(
    rule: &str,
    i: &IecInput,
    limit: impl Fn(usize) -> Option<f64>,
    ignore_below: f64,
) -> Alternative {
    let mut hv: Vec<HarmonicVerdict> = (2..=MAX_ORDER)
        .map(|h| {
            let cur = i.harmonics.get(h).copied().unwrap_or(0.0);
            let lim = limit(h);
            let status = match lim {
                None => Status::NoLimit,
                Some(_) if cur < ignore_below => Status::Ignored,
                Some(l) if cur <= l => Status::Pass,
                Some(_) => Status::Fail,
            };
            HarmonicVerdict {
                order: h,
                current: cur,
                limit: lim,
                ratio: lim.map(|l| cur / l),
                margin: lim.map(|l| l - cur),
                status,
            }
        })
        .collect();
    // 6.3.3.4: odd orders 21..39 may exceed the limit by up to 50 % when the measured POHC is at
    // most the POHC of the limits (all of those orders must have a limit)
    let high: Vec<usize> = (21..=39).step_by(2).collect();
    if high.iter().all(|&h| limit(h).is_some()) {
        let pohc_lim = root_sum_sq(high.iter().map(|&h| limit(h).unwrap_or(0.0)));
        let pohc = root_sum_sq(
            high.iter()
                .map(|&h| i.harmonics.get(h).copied().unwrap_or(0.0)),
        );
        if pohc <= pohc_lim {
            for v in hv.iter_mut() {
                if v.order >= 21
                    && v.order % 2 == 1
                    && v.status == Status::Fail
                    && v.ratio.is_some_and(|r| r <= 1.5)
                {
                    v.status = Status::PohcExempt;
                }
            }
        }
    }
    let pass = hv.iter().all(|v| v.status.passes());
    Alternative {
        rule: rule.into(),
        harmonics: hv,
        conditions: vec![],
        pass,
    }
}

/// Evaluates the harmonic currents of `i` against the limits of its class.
pub fn evaluate(i: &IecInput) -> IecReport {
    let mut notices = vec![];
    let hs = &i.harmonics;
    let at = |h: usize| hs.get(h).copied().unwrap_or(0.0);
    let i1 = at(1);
    let thc = root_sum_sq((2..=MAX_ORDER).map(at));
    // ratio only for a resolved fundamental (crate::power::FUNDAMENTAL_FLOOR)
    let thd = crate::power::fundamental_resolved(i1, i.irms).then(|| thc / i1);
    let pohc = root_sum_sq((21..=39).step_by(2).map(at));
    // 6.3.3.4 (AMD2): disregard harmonics below 0.6 % of the input current or 5 mA
    let ignore_below = {
        let a = 0.006 * i.irms;
        if a > 5e-3 { a } else { 5e-3 }
    };
    let src = if i.power_given {
        "the given power"
    } else {
        "the measured active power (the standard uses the rated / specified power: give --power)"
    };
    // scope (6.1): <= 16 A, 50 / 60 Hz
    if i.irms > 16.0 {
        notices.push(format!(
            "input current {:.3} A > 16 A: outside the scope of IEC 61000-3-2 (6.1)",
            i.irms
        ));
    }
    let f_ok = [50.0, 60.0].iter().any(|f| (i.freq - f).abs() <= 0.005 * f);
    if !f_ok {
        notices.push(format!(
            "fundamental {:.4} Hz is not 50 or 60 Hz +-0.5 %: the limits apply to 50 / 60 Hz \
             mains (6.1, A.2)",
            i.freq
        ));
    }
    if let Some(v1) = i.v1 {
        let v_ok = [220.0, 230.0, 240.0]
            .iter()
            .any(|u| (v1 - u).abs() <= 0.02 * u);
        if !v_ok {
            notices.push(format!(
                "supply fundamental {v1:.2} V RMS is not 220 / 230 / 240 V +-2 % (6.1, A.2)"
            ));
        }
    }
    let mut alternatives = vec![];
    let mut no_limits = false;
    match i.class {
        IecClass::A | IecClass::B | IecClass::D => {
            if i.power <= 75.0 {
                // 7.1: equipment other than lighting with rated power <= 75 W
                no_limits = true;
                notices.push(format!(
                    "no limits: power {:.4} W <= 75 W (7.1, equipment other than lighting), {src}",
                    i.power
                ));
            }
        }
        IecClass::C => {
            if i.power < 5.0 {
                no_limits = true;
                notices.push(format!(
                    "no limits: lighting power {:.4} W < 5 W (7.1), {src}",
                    i.power
                ));
            }
        }
    }
    if !no_limits {
        match i.class {
            IecClass::A => {
                alternatives.push(evaluate_set("Table 1 (Class A)", i, table1, ignore_below))
            }
            IecClass::B => alternatives.push(evaluate_set(
                "Table 1 x 1.5 (Class B, 7.3)",
                i,
                |h| table1(h).map(|l| 1.5 * l),
                ignore_below,
            )),
            IecClass::D => {
                if i.power > 600.0 {
                    notices.push(format!(
                        "Class D covers specified power <= 600 W (5.1); this power is {:.4} W, {src}",
                        i.power
                    ));
                }
                if i.power_given && i.measured_power > 0.0 {
                    let d = (i.power - i.measured_power).abs() / i.measured_power;
                    if d > 0.10 {
                        notices.push(format!(
                            "the given power {:.4} W differs from the measured {:.4} W by {:.1} % \
                             (> 10 %, 6.3.2: a specified power must be within +-10 % of the \
                             measured value)",
                            i.power,
                            i.measured_power,
                            100.0 * d
                        ));
                    }
                }
                let p = i.power;
                alternatives.push(evaluate_set(
                    "Table 3 (Class D): min(mA/W x P, maximum)",
                    i,
                    |h| match (table3_ma_per_w(h), table3_amax(h)) {
                        (Some(m), Some(a)) => {
                            let l = m * 1e-3 * p;
                            Some(if l < a { l } else { a })
                        }
                        _ => None,
                    },
                    ignore_below,
                ));
            }
            IecClass::C => {
                let i1r = i.i1_ref;
                // a measured fundamental must be resolved (crate::FUNDAMENTAL_FLOOR): a DC
                // pair's DFT-noise "fundamental" would scale the relative limits to ~0
                let usable = if i.i1_given {
                    i1r > 0.0
                } else {
                    crate::fundamental_resolved(i1r, i.irms)
                };
                if i1r.is_nan() || i1r <= 0.0 {
                    notices.push(
                        "Class C: the fundamental current is 0: the relative limits cannot be \
                         evaluated (no verdict)"
                            .into(),
                    );
                } else if !usable {
                    notices.push(format!(
                        "Class C: the measured fundamental current {i1r:e} A is at or below \
                         {:e} x the input RMS current {:e} A: the relative limits cannot be \
                         evaluated (no verdict; give --fundamental-current)",
                        crate::FUNDAMENTAL_FLOOR,
                        i.irms
                    ));
                } else if !i.i1_given {
                    notices.push(
                        "Class C: the relative limits use the measured fundamental current \
                         (6.3.2: the standard uses the manufacturer-specified value; give \
                         --fundamental-current)"
                            .into(),
                    );
                }
                if i.power > 25.0 && usable {
                    if i.pf.is_some_and(|pf| pf < 0.90) {
                        notices.push(format!(
                            "Class C: the h3 limit of 27 % assumes PF >= 0.90 (Table 2 footnote) and \
                             the measured PF is {:.4}; the standard has no other limit, 27 % is used",
                            i.pf.unwrap_or(f64::NAN)
                        ));
                    }
                    alternatives.push(evaluate_set(
                        "Table 2 (Class C > 25 W), % of the fundamental",
                        i,
                        |h| table2_pct(h).map(|p| p * 1e-2 * i1r),
                        ignore_below,
                    ));
                } else if usable {
                    let p = i.power;
                    alternatives.push(evaluate_set(
                        "7.4.3 alternative 1 (Class C 5..25 W): Table 3 mA/W x P",
                        i,
                        |h| table3_ma_per_w(h).map(|m| m * 1e-3 * p),
                        ignore_below,
                    ));
                    let mut a2 = evaluate_set(
                        "7.4.3 alternative 2 (Class C 5..25 W): h3 <= 86 %, h5 <= 61 % + waveform",
                        i,
                        |h| class_c_alt2_pct(h).map(|p| p * 1e-2 * i1r),
                        ignore_below,
                    );
                    match &i.waveform {
                        Ok(w) => {
                            a2.conditions.push((
                                format!(
                                    "waveform: 5 % threshold at {:.2} deg (<= 60), peak at {:.2} \
                                     deg (<= 65), below threshold again at {:.2} deg (>= 90)",
                                    w.threshold_angle, w.peak_angle, w.fall_angle
                                ),
                                w.pass,
                            ));
                            a2.pass = a2.pass && w.pass;
                        }
                        Err(e) => {
                            a2.conditions
                                .push((format!("waveform rule not evaluated: {e}"), false));
                            a2.pass = false;
                        }
                    }
                    alternatives.push(a2);
                    let mut a3 = evaluate_set(
                        "7.4.3 alternative 3 (Class C 5..25 W): THD <= 70 %, h2..h11 relative",
                        i,
                        |h| class_c_alt3_pct(h).map(|p| p * 1e-2 * i1r),
                        ignore_below,
                    );
                    let thd_ok = thd.is_some_and(|t| t <= 0.70);
                    a3.conditions.push((
                        format!(
                            "THD {} <= 70 %",
                            thd.map_or("n/a".into(), |t| format!("{:.2} %", 100.0 * t))
                        ),
                        thd_ok,
                    ));
                    a3.pass = a3.pass && thd_ok;
                    alternatives.push(a3);
                }
            }
        }
    }
    let chosen = if alternatives.is_empty() {
        None
    } else {
        Some(alternatives.iter().position(|a| a.pass).unwrap_or(0))
    };
    let pass = no_limits || chosen.is_some_and(|c| alternatives[c].pass);
    IecReport {
        class: i.class,
        power: i.power,
        power_given: i.power_given,
        i1_ref: i.i1_ref,
        thc,
        thd,
        pohc,
        no_limits,
        alternatives,
        chosen,
        pass,
        notices,
    }
}

/// The Class C 5..25 W alternative 2 waveform rule (7.4.3 alt 2): `y` holds `m` uniform
/// samples of the input current over `n` whole cycles (periodic: sample m would be sample 0);
/// `theta_v` is the phase (rad) of the voltage fundamental, cos reference at the first sample.
/// From every zero crossing of the fundamental voltage, with the threshold 5 % of the highest
/// |i| of the window: the current reaches the threshold at or before 60 deg, peaks at or before
/// 65 deg, and does not fall below the threshold before 90 deg. It counts in the direction of the
/// voltage of that half cycle: the end of a current that lags is still that of the half cycle
/// before, and no pulse that falls.
pub fn waveform_rule(y: &[f64], n: usize, theta_v: f64) -> Result<WaveformCheck, String> {
    let m = y.len();
    if n == 0 || m < 360 * n {
        return Err(format!(
            "{m} samples for {n} cycle(s): need at least 360 per cycle"
        ));
    }
    let peak = y
        .iter()
        .fold(0.0, |a: f64, &v| if v.abs() > a { v.abs() } else { a });
    if peak.is_nan() || peak <= 0.0 {
        return Err("the current is zero".into());
    }
    let thr = 0.05 * peak;
    let per = m as f64 / n as f64; // samples per cycle
    let tau = std::f64::consts::TAU;
    // voltage fundamental cos(2 pi k / per + theta) = 0 at k = per (pi/2 - theta) / 2pi + j per/2
    let mut k0 = per * (0.25 - theta_v / tau);
    let half = 0.5 * per;
    while k0 < 0.0 {
        k0 += half;
    }
    while k0 >= half {
        k0 -= half;
    }
    // a load takes power: its current has the sign of the voltage, whichever way it was measured
    let power: f64 = (y.iter().enumerate())
        .map(|(k, i)| i * fs_libm::cos(tau * (k as f64 / per).fract() + theta_v))
        .sum();
    let (mut thr_worst, mut peak_worst, mut fall_first) = (0.0f64, 0.0f64, 180.0f64);
    let mut pass = true;
    let deg = |s: f64| s / per * 360.0;
    for c in 0..(2 * n) {
        let start = k0 + c as f64 * half;
        let first = start.ceil() as usize;
        let last = (start + half).floor() as usize; // inclusive end of the half cycle
        let middle = fs_libm::cos(tau * (start / per + 0.25) + theta_v);
        let sign = if middle * power < 0.0 { -1.0 } else { 1.0 };
        let at = |k: usize| sign * y[k % m];
        let mut reach: Option<usize> = None;
        let mut pk = (first, 0.0);
        let mut fall: Option<usize> = None;
        for k in first..=last {
            let a = at(k);
            if a > pk.1 {
                pk = (k, a);
            }
            if reach.is_none() && a >= thr {
                reach = Some(k);
            } else if reach.is_some() && fall.is_none() && a < thr {
                fall = Some(k);
            }
        }
        let Some(r) = reach else {
            // no current in this half cycle: the threshold is never reached
            pass = false;
            thr_worst = 180.0;
            continue;
        };
        let ra = deg(r as f64 - start);
        let pa = deg(pk.0 as f64 - start);
        let fa = fall.map_or(180.0, |f| deg(f as f64 - start));
        if ra > thr_worst {
            thr_worst = ra;
        }
        if pa > peak_worst {
            peak_worst = pa;
        }
        if fa < fall_first {
            fall_first = fa;
        }
        if ra > 60.0 || pa > 65.0 || fa < 90.0 {
            pass = false;
        }
    }
    Ok(WaveformCheck {
        threshold_angle: thr_worst,
        peak_angle: peak_worst,
        fall_angle: fall_first,
        pass,
    })
}
