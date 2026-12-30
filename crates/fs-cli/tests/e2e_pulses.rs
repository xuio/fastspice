//! `fastspice pulses` end to end: every pulse file of the library (every name, every level) is
//! written by the CLI, simulated by fastspice on the calibration load its standard names, and
//! the waveform parameters are checked against the standard's own tolerances:
//! * ESD (IEC 61000-4-2 Table 3), 2 ohm target: peak +-15 %, t_r 0.8 ns +-25 %, I@30 / I@60 ns
//!   +-30 % (from the 10 % instant);
//! * EFT (IEC 61000-4-4 6.2.2 / Table 2): 50 ohm: V_p = V/2 +-10 %, t_r 5 +-1.5 ns, t_w 50 +-15
//!   ns; 1000 ohm: V_p = V x 1000/1050 +-20 %, t_w 35..150 ns; bursts: 75 pulses, one every 1/f;
//! * surge (IEC 61000-4-5 Tables 2-6, 8): open circuit 1.2 us +-30 % / 50 us +-20 % (CDN: the
//!   Table 4 duration bands), short circuit 8 us / 20 us +-20 %, back swing at most 30 %, and V/2 +-10 % (CDN L-G: 2.5 us /
//!   25 us +-30 %, V/12 +-10 %; signal lines: 87 A at 4 kV +-20 %);
//! * surge 10/700 us (Annex A Tables A.1, A.2; fitted elements): open circuit 10 us +-30 % /
//!   700 us +-20 %, V +-10 %; short circuit 5 us / 320 us +-20 %, V/40 ohm +-10 %.
//!
//! The measured values go to stderr (`--nocapture`) as one table line per file.

mod common;
use fs_cli::pulses::{CATALOG, Pulse, WaveParams, interp, wave_params};
use fs_spec::OutputTimeout as _;
use std::path::Path;
use std::process::Command;

fn fastspice(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Simulate `deck` (text) in `dir`; returns (time, [columns]) of the named voltages.
fn sim(dir: &Path, name: &str, deck: &str, cols: &[&str]) -> (Vec<f64>, Vec<Vec<f64>>) {
    let d = dir.join(format!("{name}.net"));
    std::fs::write(&d, deck).unwrap();
    let (c, _, e) = fastspice(&["-b", d.to_str().unwrap(), "--no-ltspice-lib"]);
    assert_eq!(c, 0, "{name}: {e}");
    let raw = std::fs::read(d.with_extension("raw")).expect("raw written");
    let rf = fs_out::raw::read_raw(&raw).expect("raw readable");
    let p = &rf.plots[0];
    let t = common::real(p, "time").iter().map(|x| x.abs()).collect();
    let ys = cols.iter().map(|c| common::real(p, c).to_vec()).collect();
    (t, ys)
}

fn check(ok: &mut Vec<String>, what: &str, x: f64, lo: f64, hi: f64) {
    if !(x >= lo && x <= hi) {
        ok.push(format!("{what} = {x:.4e} not in [{lo:.4e}, {hi:.4e}]"));
    }
}

fn band(ok: &mut Vec<String>, what: &str, x: f64, nominal: f64, rel: f64) {
    check(ok, what, x, nominal * (1.0 - rel), nominal * (1.0 + rel));
}

fn params(t: &[f64], y: &[f64], what: &str) -> WaveParams {
    wave_params(t, y).unwrap_or_else(|| panic!("{what}: no pulse"))
}

fn esd(dir: &Path, p: &Pulse, l: u8, kv: f64, lib: &str, fails: &mut Vec<String>) {
    let sub = p.subckt(l);
    let deck = format!(
        "* {sub} into the 2 ohm target\n.lib {lib}\nX1 a 0 {sub}\nRt a 0 2\n.tran 0 200n 0 50p\n.end\n"
    );
    let (t, ys) = sim(dir, &sub, &deck, &["v(a)"]);
    let i: Vec<f64> = ys[0].iter().map(|v| v / 2.0).collect();
    let w = params(&t, &i, &sub);
    let (i30, i60) = (interp(&t, &i, w.t10 + 30e-9), interp(&t, &i, w.t10 + 60e-9));
    eprintln!(
        "{sub:<22} Ipk {:7.3} A  tr {:6.3} ns  I30 {:7.3} A  I60 {:7.3} A",
        w.peak,
        w.rise_10_90() * 1e9,
        i30,
        i60
    );
    band(fails, &format!("{sub} Ipk"), w.peak, 3.75 * kv, 0.15);
    band(fails, &format!("{sub} tr"), w.rise_10_90(), 0.8e-9, 0.25);
    band(fails, &format!("{sub} I30"), i30, 2.0 * kv, 0.30);
    band(fails, &format!("{sub} I60"), i60, 1.0 * kv, 0.30);
}

fn eft(dir: &Path, p: &Pulse, l: u8, kv: f64, lib: &str, fails: &mut Vec<String>) {
    let sub = p.subckt(l);
    let burst_hz = if p.name.ends_with("-5k") {
        Some(5e3)
    } else if p.name.ends_with("-100k") {
        Some(100e3)
    } else {
        None
    };
    let tstop = match burst_hz {
        Some(hz) => 75.0 / hz,
        None => 1e-6,
    };
    let deck = format!(
        "* {sub} into 50 ohm and 1000 ohm\n.lib {lib}\nX1 a 0 {sub}\nR50 a 0 50\nX2 b 0 {sub}\nR1k b 0 1k\n.tran 0 {tstop:e} 0 {:e}\n.end\n",
        if burst_hz.is_some() { 1e-6 } else { 0.2e-9 }
    );
    let (t, ys) = sim(dir, &sub, &deck, &["v(a)", "v(b)"]);
    // the first pulse (bursts: up to half a period)
    let cut = burst_hz.map_or(t.len(), |hz| t.partition_point(|&x| x < 0.5 / hz));
    let w50 = params(&t[..cut], &ys[0][..cut], &sub);
    let w1k = params(&t[..cut], &ys[1][..cut], &sub);
    let mut line = format!(
        "{sub:<22} 50R: Vp {:7.1} V tr {:5.2} ns tw {:6.2} ns | 1k: Vp {:7.1} V tr {:5.2} ns tw {:6.2} ns",
        w50.peak,
        w50.rise_10_90() * 1e9,
        w50.width_50().unwrap_or(f64::NAN) * 1e9,
        w1k.peak,
        w1k.rise_10_90() * 1e9,
        w1k.width_50().unwrap_or(f64::NAN) * 1e9
    );
    band(fails, &format!("{sub} 50R Vp"), w50.peak, 0.5e3 * kv, 0.10);
    band(
        fails,
        &format!("{sub} 50R tr"),
        w50.rise_10_90(),
        5e-9,
        0.30,
    );
    band(
        fails,
        &format!("{sub} 50R tw"),
        w50.width_50().unwrap_or(0.0),
        50e-9,
        0.30,
    );
    band(
        fails,
        &format!("{sub} 1k Vp"),
        w1k.peak,
        1e3 * kv * 1000.0 / 1050.0,
        0.20,
    );
    band(fails, &format!("{sub} 1k tr"), w1k.rise_10_90(), 5e-9, 0.30);
    check(
        fails,
        &format!("{sub} 1k tw"),
        w1k.width_50().unwrap_or(0.0),
        35e-9,
        150e-9,
    );
    if let Some(hz) = burst_hz {
        // pulses = rising crossings of half the first peak on the 50 ohm load
        let lvl = 0.5 * w50.peak;
        let starts: Vec<f64> = (1..t.len())
            .filter(|&k| ys[0][k] >= lvl && ys[0][k - 1] < lvl)
            .map(|k| t[k])
            .collect();
        let spacing = (starts[starts.len() - 1] - starts[0]) / (starts.len() - 1) as f64;
        line += &format!(" | {} pulses, every {:.4e} s", starts.len(), spacing);
        if starts.len() != 75 {
            fails.push(format!(
                "{sub}: {} pulses in the burst, not 75",
                starts.len()
            ));
        }
        band(
            fails,
            &format!("{sub} pulse spacing"),
            spacing,
            1.0 / hz,
            0.01,
        );
    }
    eprintln!("{line}");
}

fn surge(dir: &Path, p: &Pulse, l: u8, kv: f64, lib: &str, fails: &mut Vec<String>) {
    let sub = p.subckt(l);
    let deck = format!(
        "* {sub} open circuit and short circuit\n.lib {lib}\nX1 a 0 {sub}\nRoc a 0 1e9\nX2 b 0 {sub}\nRsc b 0 1m\n.tran 0 200u 0 20n\n.end\n"
    );
    let (t, ys) = sim(dir, &sub, &deck, &["v(a)", "v(b)"]);
    let isc: Vec<f64> = ys[1].iter().map(|v| v / 1e-3).collect();
    let wv = params(&t, &ys[0], &sub);
    let wi = params(&t, &isc, &sub);
    let v_tw = wv.width_50().unwrap_or(f64::NAN);
    let i_tw = wi.width_50().unwrap_or(f64::NAN);
    eprintln!(
        "{sub:<22} Voc {:7.1} V Tf {:5.3} us Tw {:6.2} us | Isc {:8.2} A Tf {:5.3} us Tw {:6.2} us",
        wv.peak,
        wv.front_voltage() * 1e6,
        v_tw * 1e6,
        wi.peak,
        wi.front_current() * 1e6,
        i_tw * 1e6
    );
    let back = isc.iter().copied().fold(0.0, fs_spec::fmin) / wi.peak;
    let v = kv * 1e3;
    band(fails, &format!("{sub} Voc"), wv.peak, v, 0.10);
    band(
        fails,
        &format!("{sub} Voc Tf"),
        wv.front_voltage(),
        1.2e-6,
        0.30,
    );
    match p.name {
        "surge-cwg" => {
            band(fails, &format!("{sub} Voc Tw"), v_tw, 50e-6, 0.20);
            band(fails, &format!("{sub} Isc"), wi.peak, v / 2.0, 0.10);
            band(
                fails,
                &format!("{sub} Isc Tf"),
                wi.front_current(),
                8e-6,
                0.20,
            );
            band(fails, &format!("{sub} Isc Td"), 1.18 * i_tw, 20e-6, 0.20);
            check(fails, &format!("{sub} Isc back swing"), back, -0.30, 0.0);
        }
        "surge-cdn-ll" => {
            check(fails, &format!("{sub} Voc Tw"), v_tw, 40e-6, 60e-6);
            band(fails, &format!("{sub} Isc"), wi.peak, v / 2.0, 0.10);
            band(
                fails,
                &format!("{sub} Isc Tf"),
                wi.front_current(),
                8e-6,
                0.20,
            );
            band(fails, &format!("{sub} Isc Td"), 1.18 * i_tw, 20e-6, 0.20);
            check(fails, &format!("{sub} Isc back swing"), back, -0.30, 0.0);
        }
        "surge-cdn-lg" => {
            check(fails, &format!("{sub} Voc Tw"), v_tw, 25e-6, 60e-6);
            band(fails, &format!("{sub} Isc"), wi.peak, v / 12.0, 0.10);
            band(
                fails,
                &format!("{sub} Isc Tf"),
                wi.front_current(),
                2.5e-6,
                0.30,
            );
            band(fails, &format!("{sub} Isc Td"), 1.04 * i_tw, 25e-6, 0.30);
        }
        "surge-cdn-signal" => {
            band(fails, &format!("{sub} Isc"), wi.peak, 87.0 * kv / 4.0, 0.20);
        }
        x => panic!("no surge checks for {x}"),
    }
}

/// IEC 61000-4-5 Annex A 10/700 us generator (fitted elements): Table A.1 times, Table A.2
/// peaks (V_oc = setting, I_sc = setting / 40 ohm, +-10 %).
fn telecom(dir: &Path, p: &Pulse, l: u8, kv: f64, lib: &str, fails: &mut Vec<String>) {
    let sub = p.subckt(l);
    let deck = format!(
        "* {sub} open circuit and short circuit\n.lib {lib}\nX1 a 0 {sub}\nRoc a 0 1e9\nX2 b 0 {sub}\nRsc b 0 1m\n.tran 0 2m 0 0.1u\n.end\n"
    );
    let (t, ys) = sim(dir, &sub, &deck, &["v(a)", "v(b)"]);
    let isc: Vec<f64> = ys[1].iter().map(|v| v / 1e-3).collect();
    let wv = params(&t, &ys[0], &sub);
    let wi = params(&t, &isc, &sub);
    let v_tw = wv.width_50().unwrap_or(f64::NAN);
    let i_tw = wi.width_50().unwrap_or(f64::NAN);
    eprintln!(
        "{sub:<22} Voc {:7.1} V Tf {:5.3} us Tw {:6.2} us | Isc {:8.2} A Tf {:5.3} us Tw {:6.2} us",
        wv.peak,
        wv.front_voltage() * 1e6,
        v_tw * 1e6,
        wi.peak,
        wi.front_current() * 1e6,
        i_tw * 1e6
    );
    let v = kv * 1e3;
    band(fails, &format!("{sub} Voc"), wv.peak, v, 0.10);
    band(
        fails,
        &format!("{sub} Voc Tf"),
        wv.front_voltage(),
        10e-6,
        0.30,
    );
    band(fails, &format!("{sub} Voc Td"), v_tw, 700e-6, 0.20);
    band(fails, &format!("{sub} Isc"), wi.peak, v / 40.0, 0.10);
    band(
        fails,
        &format!("{sub} Isc Tf"),
        wi.front_current(),
        5e-6,
        0.20,
    );
    band(fails, &format!("{sub} Isc Td"), i_tw, 320e-6, 0.20);
    // tighter than the standard: the fit sits within a few % of every nominal
    band(fails, &format!("{sub} Voc (fit)"), wv.peak, v, 0.01);
    band(fails, &format!("{sub} Isc (fit)"), wi.peak, v / 40.0, 0.02);
    band(fails, &format!("{sub} Voc Td (fit)"), v_tw, 700e-6, 0.03);
    band(fails, &format!("{sub} Isc Td (fit)"), i_tw, 320e-6, 0.03);
}

#[test]
fn every_pulse_file_meets_its_standard() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-pulses-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let (c, out, e) = fastspice(&["pulses", "write", "all", "-o", dir.to_str().unwrap()]);
    assert_eq!(c, 0, "{e}");
    let n: usize = CATALOG.iter().map(|p| p.levels.len()).sum();
    assert_eq!(out.lines().count(), n);
    let mut fails = Vec::new();
    for p in CATALOG {
        for &(l, kv) in p.levels {
            let lib = dir.join(format!("{}.lib", p.subckt(l)));
            let lib = lib.to_str().unwrap();
            if p.name.starts_with("esd-") {
                esd(&dir, p, l, kv, lib, &mut fails);
            } else if p.name.starts_with("eft-") {
                eft(&dir, p, l, kv, lib, &mut fails);
            } else if p.name == "surge-telecom" {
                telecom(&dir, p, l, kv, lib, &mut fails);
            } else {
                surge(&dir, p, l, kv, lib, &mut fails);
            }
        }
    }
    std::fs::remove_dir_all(&dir).ok();
    assert!(
        fails.is_empty(),
        "outside the standard's tolerance:\n{}",
        fails.join("\n")
    );
}

#[test]
fn cli_usage_errors() {
    assert_eq!(fastspice(&["pulses", "write", "nope", "--level", "1"]).0, 2);
    let (c, out, _) = fastspice(&["pulses", "list"]);
    assert_eq!(c, 0);
    assert!(out.contains("surge-cwg"));
}
