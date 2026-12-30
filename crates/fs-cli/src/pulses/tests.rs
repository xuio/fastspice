use super::*;

/// The PWL (t, v) pairs of the `V1` source in a generated `.lib` text (what the file carries).
fn pwl_of(text: &str) -> (Vec<f64>, Vec<f64>) {
    let start = text.find("PWL(").expect("PWL source") + 4;
    let end = start + text[start..].find(')').expect("PWL end");
    let nums: Vec<f64> = text[start..end]
        .split_whitespace()
        .filter(|w| *w != "+")
        .map(|w| w.parse::<f64>().unwrap_or_else(|_| panic!("number {w:?}")))
        .collect();
    assert_eq!(nums.len() % 2, 0);
    let t: Vec<f64> = nums.iter().step_by(2).copied().collect();
    let v: Vec<f64> = nums.iter().skip(1).step_by(2).copied().collect();
    (t, v)
}

fn within(x: f64, nominal: f64, tol_rel: f64) -> bool {
    (x - nominal).abs() <= tol_rel * nominal
}

/// IEC 61000-4-2 Table 3 for every contact level, on the PWL the file carries (current into the
/// 2 ohm target = V / (330 + 2)): peak +-15 %, t_r 0.8 ns +-25 %, I@30 / I@60 ns +-30 % (from the
/// 10 % instant). Tighter: the ideal equation itself hits Table 3 within a few %.
#[test]
fn esd_contact_meets_table_3() {
    let p = find("esd-contact").unwrap();
    for &(l, kv) in p.levels {
        let (t, v) = pwl_of(&p.lib_text(l).unwrap());
        let i: Vec<f64> = v.iter().map(|x| x / (ESD_RD + ESD_TARGET)).collect();
        let w = wave_params(&t, &i).unwrap();
        let ipk = 3.75 * kv;
        let (i30, i60) = (interp(&t, &i, w.t10 + 30e-9), interp(&t, &i, w.t10 + 60e-9));
        assert!(within(w.peak, ipk, 0.15), "L{l} peak {}", w.peak);
        assert!(
            within(w.rise_10_90(), 0.8e-9, 0.25),
            "L{l} tr {}",
            w.rise_10_90()
        );
        assert!(within(i30, 2.0 * kv, 0.30), "L{l} I30 {i30}");
        assert!(within(i60, 1.0 * kv, 0.30), "L{l} I60 {i60}");
        // the ideal waveform is close to the table centre (guards the constants)
        assert!(within(w.peak, ipk, 0.05), "L{l} peak {} vs {ipk}", w.peak);
        assert!(within(i30, 2.0 * kv, 0.10), "L{l} I30 {i30}");
        assert!(within(i60, 1.0 * kv, 0.10), "L{l} I60 {i60}");
        // the file ends at 0 and its times increase
        assert_eq!(*v.last().unwrap(), 0.0);
        assert!(t.windows(2).all(|w| w[1] > w[0]));
    }
}

#[test]
fn esd_air_is_flagged_and_scaled() {
    let p = find("esd-air").unwrap();
    assert!(p.approximation);
    let text = p.lib_text(4).unwrap();
    assert!(text.contains("APPROXIMATION"));
    let (t, v) = pwl_of(&text);
    let i: Vec<f64> = v.iter().map(|x| x / (ESD_RD + ESD_TARGET)).collect();
    let w = wave_params(&t, &i).unwrap();
    assert!(within(w.peak, 3.75 * 15.0, 0.05), "{}", w.peak);
}

/// IEC 61000-4-4 6.2.2 open-circuit pulse: peak = the set voltage, t_r 5 +-1.5 ns, t_w 50 ns
/// (the 50 ohm tolerance +-15 ns, the tighter one); the PWL interpolation error stays below
/// PWL_TOL of the peak.
#[test]
fn eft_pulse_open_circuit() {
    for name in ["eft-pulse-power", "eft-pulse-signal"] {
        let p = find(name).unwrap();
        for &(l, kv) in p.levels {
            let (t, v) = pwl_of(&p.lib_text(l).unwrap());
            let w = wave_params(&t, &v).unwrap();
            assert!(
                within(w.peak, kv * 1e3, 0.02),
                "{name} L{l} peak {}",
                w.peak
            );
            assert!(
                within(w.rise_10_90(), 5e-9, 0.30),
                "{name} tr {}",
                w.rise_10_90()
            );
            assert!(within(w.width_50().unwrap(), 50e-9, 0.30), "{name} tw");
            // interpolation error at the midpoints, against the equation
            for k in 1..t.len() - 1 {
                let m = 0.5 * (t[k - 1] + t[k]);
                let e = (eft_voltage(m, kv) - 0.5 * (v[k - 1] + v[k])).abs();
                assert!(e <= 1.01 * PWL_TOL * w.peak, "{name} L{l} t {m}: err {e}");
            }
            assert!(t.len() < 200, "{name}: {} points", t.len());
        }
    }
}

/// A burst file holds 75 copies of the single pulse, one every 1/f.
#[test]
fn eft_burst_structure() {
    for (name, hz) in [("eft-power-5k", 5e3), ("eft-signal-100k", 100e3)] {
        let p = find(name).unwrap();
        let single = if name.starts_with("eft-power") {
            "eft-pulse-power"
        } else {
            "eft-pulse-signal"
        };
        let (t1, v1) = pwl_of(&find(single).unwrap().lib_text(2).unwrap());
        let (t, v) = pwl_of(&p.lib_text(2).unwrap());
        assert_eq!(t.len(), EFT_PULSES * t1.len(), "{name}");
        assert!(t.windows(2).all(|w| w[1] > w[0]), "{name}: times increase");
        // pulse 40 starts at 40/f with the same shape
        let n1 = t1.len() - 1;
        let k0 = 40 * t1.len();
        assert_eq!(v[k0], 0.0);
        assert!((t[k0] - 40.0 / hz).abs() < 1e-15);
        for j in 0..=n1 {
            assert_eq!(v[k0 + j], v1[j], "{name} point {j}");
        }
        // the last pulse ends before 75/f
        assert!(*t.last().unwrap() < EFT_PULSES as f64 / hz);
    }
}

fn cwg_wave(open: bool) -> (Vec<f64>, Vec<f64>) {
    let n = 200_000;
    let t: Vec<f64> = (0..=n).map(|i| 200e-6 * i as f64 / n as f64).collect();
    let y = t.iter().map(|&x| cwg_current(x, open)).collect();
    (t, y)
}

/// The short-circuit current per volt of charge through 18 uF: steps of the midpoint rule, 1 ns.
fn cwg_through_18u() -> (Vec<f64>, Vec<f64>) {
    let slope = |x: [f64; 3]| {
        // charge, current of the inductor, voltage of the 18 uF
        let out = x[1] - x[2] / CWG_RS2;
        [
            -(x[0] / CWG_RS1 + x[1]) / CWG_CC,
            (x[0] - CWG_RM * x[1] - x[2]) / CWG_LR,
            out / 18e-6,
        ]
    };
    let h = 1e-9;
    let mut x = [1.0, 0.0, 0.0];
    let (mut t, mut y) = (vec![0.0], vec![0.0]);
    for i in 1..=200_000 {
        let a = slope(x);
        let b = slope(std::array::from_fn(|k| x[k] + 0.5 * h * a[k]));
        x = std::array::from_fn(|k| x[k] + h * b[k]);
        t.push(i as f64 * h);
        y.push(x[1] - x[2] / CWG_RS2);
    }
    (t, y)
}

/// The combination-wave generator elements meet IEC 61000-4-5 Table 2 in closed form, bare and
/// through the 18 uF line to line: every value within 80 % of its tolerance (voltage 1.2 us
/// +-30 %, 50 us +-20 %, current 8 and 20 us +-20 %, V/I 2 ohm +-10 %, back swing of the current
/// at most 30 % of its peak).
#[test]
fn cwg_meets_table_2() {
    let (t, i) = cwg_wave(true);
    let v: Vec<f64> = i.iter().map(|x| x * CWG_RS2).collect();
    let wv = wave_params(&t, &v).unwrap();
    let near = |what: &str, got: f64, want: f64, tol: f64| {
        assert!(within(got, want, 0.8 * tol), "{what}: {got:e}");
    };
    near("voltage, front", wv.front_voltage(), 1.2e-6, 0.3);
    near("voltage, duration", wv.width_50().unwrap(), 50e-6, 0.2);
    for (what, (t, i)) in [("bare", cwg_wave(false)), ("18 uF", cwg_through_18u())] {
        let wi = wave_params(&t, &i).unwrap();
        let back = i.iter().copied().fold(0.0, fs_spec::fmin) / wi.peak;
        near(what, wi.front_current(), 8e-6, 0.2);
        near(what, 1.18 * wi.width_50().unwrap(), 20e-6, 0.2);
        near(what, wv.peak / wi.peak, 2.0, 0.1);
        assert!((-0.27..=0.0).contains(&back), "{what}: back swing {back}");
    }
    // the closed-form peak used to scale the charge voltage
    assert!(within(cwg_voc_peak_per_volt(), wv.peak, 1e-6));
}

#[test]
fn surge_lib_charge_voltage() {
    let text = find("surge-cwg").unwrap().lib_text(4).unwrap();
    let line = text.lines().find(|l| l.starts_with("Vchg")).unwrap();
    let v0: f64 = line
        .trim_end_matches(')')
        .split_whitespace()
        .last()
        .unwrap()
        .parse()
        .unwrap();
    assert!(within(v0 * cwg_voc_peak_per_volt(), 4000.0, 1e-6), "{v0}");
    let ll = find("surge-cdn-ll").unwrap();
    assert!(ll.kv(1).is_none());
    assert!(ll.lib_text(2).unwrap().contains("Ccpl o p 18u"));
}

/// The closed-form 10/700 generator waveform on a 2 ms grid (0.02 us steps up to 40 us, then
/// 0.5 us): per volt of charge, the open-circuit voltage or Rm2 x the short-circuit current.
fn telecom_wave(f: &dyn Fn(f64) -> f64) -> (Vec<f64>, Vec<f64>) {
    let t: Vec<f64> = (0..2000)
        .map(|i| i as f64 * 0.02e-6)
        .chain((1..=3920).map(|i| 40e-6 + i as f64 * 0.5e-6))
        .collect();
    let y = t.iter().map(|&x| f(x)).collect();
    (t, y)
}

/// The Annex E reference waveform f(t) = a/k * (t/tau1)^eta / (1 + (t/tau1)^eta) * exp(-t/tau2).
fn annex_e(t: f64, tau1: f64, tau2: f64, a: f64, eta: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    let k = exp(-(tau1 / tau2) * pow(eta * tau2 / tau1, 1.0 / eta));
    let x = pow(t / tau1, eta);
    a / k * x / (1.0 + x) * exp(-t / tau2)
}

/// The fitted 10/700 generator meets IEC 61000-4-5 Table A.1 (closed form) well inside the
/// tolerance: V_oc front 10 us (+-30 %) and duration 700 us (+-20 %) within 3 %, I_sc front 5 us
/// and duration 320 us (+-20 %) within 3 %; V_oc,peak / I_sc,peak within 1 % of 40 ohm (Table
/// A.2, peaks +-10 %). The Annex E.3 / E.4 reference waveforms give the same times under the
/// same definitions (T_f = 1.67 x T_30-90 for voltage, 1.25 x T_10-90 for current, T_d = T_w)
/// and the generator follows their peak-normalised shape: RMS over 2 ms below 2 % (fit: 1.4 /
/// 0.9 %), max after the first 20 us below 3 % (1.7 / 2.0 %). In the first microseconds the
/// RC generator's linear start differs from the reference's (t/tau1)^eta onset by up to 11 %
/// (V, at 0.9 us) / 5 % (I, at 0.3 us) of the peak: a property of the 2-pole RC topology.
#[test]
fn telecom_meets_table_a1_and_annex_e() {
    let (t, v) = telecom_wave(&|x| telecom_vx(x, true));
    let wv = wave_params(&t, &v).unwrap();
    let (_, i) = telecom_wave(&|x| telecom_vx(x, false) / TEL_RM2);
    let wi = wave_params(&t, &i).unwrap();
    let tv = (wv.front_voltage(), wv.width_50().unwrap());
    let ti = (wi.front_current(), wi.width_50().unwrap());
    assert!(within(tv.0, 10e-6, 0.03), "{tv:?}");
    assert!(within(tv.1, 700e-6, 0.03), "{tv:?}");
    assert!(within(ti.0, 5e-6, 0.03), "{ti:?}");
    assert!(within(ti.1, 320e-6, 0.03), "{ti:?}");
    assert!(
        within(wv.peak / wi.peak, 40.0, 0.01),
        "{}",
        wv.peak / wi.peak
    );
    assert!(within(telecom_voc_peak_per_volt(), wv.peak, 1e-6));
    // the definitions reproduce the nominal times on the Annex E reference waveforms
    let (_, e3) = telecom_wave(&|x| annex_e(x, 2.574e-6, 945.1e-6, 0.937, 1.749));
    let (_, e4) = telecom_wave(&|x| annex_e(x, 1.355e-6, 429.1e-6, 0.895, 1.556));
    let w3 = wave_params(&t, &e3).unwrap();
    let w4 = wave_params(&t, &e4).unwrap();
    assert!(
        within(w3.front_voltage(), 10e-6, 0.01) && within(w3.width_50().unwrap(), 700e-6, 0.01)
    );
    assert!(within(w4.front_current(), 5e-6, 0.01) && within(w4.width_50().unwrap(), 320e-6, 0.01));
    // shape: (rms, max after 20 us, max) of the peak-normalised difference
    let dev = |a: &[f64], pa: f64, b: &[f64], pb: f64| {
        let d: Vec<f64> = a
            .iter()
            .zip(b)
            .map(|(x, y)| (x / pa - y / pb).abs())
            .collect();
        let rms = sqrt(d.iter().map(|x| x * x).sum::<f64>() / d.len() as f64);
        // NaN-propagating max: a NaN fails the bounds below instead of being skipped
        let nmax = |m: f64, x: f64| if x <= m { m } else { x };
        let late = d
            .iter()
            .zip(&t)
            .filter(|(_, tt)| **tt > 20e-6)
            .fold(0.0, |m, (x, _)| nmax(m, *x));
        (rms, late, d.iter().fold(0.0, |m, x| nmax(m, *x)))
    };
    let dv = dev(&v, wv.peak, &e3, w3.peak);
    let di = dev(&i, wi.peak, &e4, w4.peak);
    assert!(dv.0 < 0.02 && dv.1 < 0.03 && dv.2 < 0.12, "E.3 {dv:?}");
    assert!(di.0 < 0.02 && di.1 < 0.03 && di.2 < 0.06, "E.4 {di:?}");
}

/// Table A.2 at every level: the charge voltage puts V_oc,peak at the setting, and I_sc,peak =
/// setting / 40 ohm within 1 % (+-10 % allowed): 12.5 / 25 / 50 / 100 A.
#[test]
fn telecom_lib_meets_table_a2() {
    let p = find("surge-telecom").unwrap();
    assert!(p.summary.contains("FITTED"));
    let ipk = {
        let (t, i) = telecom_wave(&|x| telecom_vx(x, false) / TEL_RM2);
        wave_params(&t, &i).unwrap().peak
    };
    for (l, kv, amps) in [
        (1, 0.5, 12.5),
        (2, 1.0, 25.0),
        (3, 2.0, 50.0),
        (4, 4.0, 100.0),
    ] {
        assert_eq!(p.kv(l), Some(kv));
        let text = p.lib_text(l).unwrap();
        assert!(
            text.contains("FITTED")
                && text.contains("Rm1 a x 15\n")
                && text.contains("Rm2 x p 25\n")
        );
        let line = text.lines().find(|x| x.starts_with("Vchg")).unwrap();
        let v0: f64 = line
            .trim_end_matches(')')
            .split_whitespace()
            .last()
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            within(v0 * telecom_voc_peak_per_volt(), kv * 1e3, 1e-6),
            "{v0}"
        );
        assert!(within(v0 * ipk, amps, 0.01), "level {l}: {}", v0 * ipk);
    }
    assert!(!NOT_IMPLEMENTED.iter().any(|n| n.contains("10/700")));
}

#[test]
fn every_file_is_a_subckt_and_deterministic() {
    for p in CATALOG {
        for &(l, _) in p.levels {
            let a = p.lib_text(l).unwrap();
            assert_eq!(a, p.lib_text(l).unwrap());
            let sub = p.subckt(l);
            assert!(a.contains(&format!("\n.subckt {sub} p n\n")), "{sub}");
            assert!(a.ends_with(&format!(".ends {sub}\n")), "{sub}");
            assert!(
                a.lines().all(|x| x.starts_with('*')
                    || x.starts_with('+')
                    || x.starts_with('.')
                    || x.split_whitespace().count() >= 3),
                "{sub}"
            );
        }
        assert!(p.lib_text(9).is_none());
    }
}

#[test]
fn num_format() {
    assert_eq!(num(0.0), "0");
    assert_eq!(num(330.0), "330");
    assert_eq!(num(4246.0712345), "4246.071");
    assert_eq!(num(1e-8), "1e-8");
    assert_eq!(num(1.5e-9), "1.5e-9");
    assert_eq!(num(-2.0), "-2");
    assert_eq!(num(1.2345678), "1.234568");
}

fn cli(args: &[&str]) -> (i32, String, String) {
    let a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let (mut o, mut e) = (String::new(), String::new());
    let c = run(&a, &mut o, &mut e);
    (c, o, e)
}

#[test]
fn cli_list_and_errors() {
    let (c, o, _) = cli(&["list"]);
    assert_eq!(c, 0);
    assert!(o.contains("esd-contact") && o.contains("ISO 7637"));
    let (c, o, _) = cli(&["list", "--json"]);
    assert_eq!(c, 0);
    let j: serde_json::Value = serde_json::from_str(&o).unwrap();
    assert_eq!(j["format"], "fastspice-pulses-1");
    assert_eq!(j["pulses"].as_array().unwrap().len(), CATALOG.len());
    assert_eq!(j["pulses"][0]["levels"][1]["subckt"], "esd_contact_l2");
    assert_eq!(j["pulses"][1]["approximation"], true);
    assert_eq!(cli(&["write", "nope", "--level", "1"]).0, EXIT_USAGE);
    assert_eq!(
        cli(&["write", "surge-cdn-ll", "--level", "1"]).0,
        EXIT_USAGE
    );
    assert_eq!(cli(&["write", "esd-contact", "--level", "x"]).0, EXIT_USAGE);
    assert_eq!(cli(&["write", "esd-contact", "-o", "-"]).0, EXIT_USAGE);
    assert_eq!(cli(&["write", "all", "--level", "1"]).0, EXIT_USAGE);
    assert_eq!(cli(&["frob"]).0, EXIT_USAGE);
    assert_eq!(cli(&[]).0, 0);
    let (c, o, _) = cli(&["write", "surge-cwg", "--level", "2", "-o", "-"]);
    assert_eq!(c, 0);
    assert_eq!(o, find("surge-cwg").unwrap().lib_text(2).unwrap());
}

#[test]
fn cli_write_files() {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "fs-pulses-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let d = dir.to_str().unwrap();
    // one level into an existing directory, then into a file name
    std::fs::create_dir_all(&dir).unwrap();
    let (c, o, e) = cli(&["write", "esd-contact", "--level", "3", "-o", d]);
    assert_eq!(c, 0, "{e}");
    let f = dir.join("esd_contact_l3.lib");
    assert_eq!(o.trim(), f.display().to_string());
    let text = std::fs::read_to_string(&f).unwrap();
    assert_eq!(text, find("esd-contact").unwrap().lib_text(3).unwrap());
    let g = dir.join("my.lib");
    let (c, _, _) = cli(&[
        "write",
        "eft-pulse-power",
        "--level",
        "1",
        "-o",
        g.to_str().unwrap(),
    ]);
    assert_eq!(c, 0);
    assert!(
        std::fs::read_to_string(&g)
            .unwrap()
            .contains(".subckt eft_pulse_power_l1 p n")
    );
    // every level of one pulse into a new directory; all
    let sub = dir.join("sub");
    let (c, o, _) = cli(&["write", "surge-cdn-ll", "-o", sub.to_str().unwrap()]);
    assert_eq!(c, 0);
    assert_eq!(o.lines().count(), 3);
    let all = dir.join("all");
    let (c, o, _) = cli(&["write", "all", "-o", all.to_str().unwrap()]);
    assert_eq!(c, 0);
    let n: usize = CATALOG.iter().map(|p| p.levels.len()).sum();
    assert_eq!(o.lines().count(), n);
    // an unwritable target is an I/O error
    let bad = f.join("x").join("y.lib");
    let (c, _, e) = cli(&[
        "write",
        "esd-contact",
        "--level",
        "1",
        "-o",
        bad.to_str().unwrap(),
    ]);
    assert_eq!(c, EXIT_IO, "{e}");
    std::fs::remove_dir_all(&dir).ok();
}

/// The files and the catalogue of `fastspice pulses` keep their bytes (`fastspice emc` has its own
/// form of the generators): those of 1.1.0, but for the 15 files `surge_cwg_*` and `surge_cdn_*`,
/// whose generator has new values. SHA-256 of the lines "<sha256 of a file>  <file name>" in
/// name order, and of `list --json`.
#[test]
fn files_keep_their_bytes() {
    let hex = |b: &[u8]| fs_spec::sha256::hex(&fs_spec::sha256::sha256(b));
    let mut lines: Vec<(String, String)> = CATALOG
        .iter()
        .flat_map(|p| p.levels.iter().map(move |l| (p, l.0)))
        .map(|(p, l)| {
            let name = format!("{}.lib", p.subckt(l));
            let sum = hex(p.lib_text(l).unwrap().as_bytes());
            (name.clone(), format!("{sum}  {name}\n"))
        })
        .collect();
    lines.sort();
    assert_eq!(lines.len(), 51);
    let all: String = lines.into_iter().map(|l| l.1).collect();
    assert_eq!(
        hex(all.as_bytes()),
        "68c7ae8135a680df4d9fd8282ee6da9cd9f4e96554602bda9cf1ccaaf8801fee"
    );
    assert_eq!(
        hex(format!("{}\n", list_json()).as_bytes()),
        "2631e2c0fdceff39517565c82b5c9959e3d6ad3604d39237f0e53151addf61b2"
    );
}
