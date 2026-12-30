//! `fastspice networks` end to end: every network and generator simulated and compared with its
//! standard. Impedances and transfer by `.ac` (driven with 1 A or 1 V), pulses by `.tran`.
//! Numbers whose standard text is not confirmed yet are tested against the constants of
//! `fs_emi::standards`, so a corrected constant is tested without a change here.
//! The measured values go to stderr (`--nocapture`).

mod common;
use fs_cli::emcnet::field::{self, Conductor, Line};
use fs_cli::emcnet::{Net, catalog, find};
use fs_cli::pulses::{interp, wave_params};
use fs_emi::standards::{
    cispr16_1_2 as c16, iec61000_3_3 as s33, iec61000_4_4 as s4, iec61000_4_5 as s5,
    iec61000_4_6 as s6, iec61000_4_9 as s9, iec61000_4_11 as s11, iec61000_4_12 as s12,
    iec61000_4_18 as s18, iec61000_4_29 as s29,
};
use fs_spec::OutputTimeout as _;
use std::f64::consts::PI;
use std::path::PathBuf;
use std::process::Command;

struct Dir(PathBuf);
impl Dir {
    fn new(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-e2e-networks-{tag}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    /// Runs the deck `body` with the subcircuits `nets`; the plot of its raw file.
    fn run(&self, name: &str, nets: &[&str], body: &str) -> fs_out::plot::Plot {
        let d = self.0.join(format!("{name}.net"));
        let subs: String = nets.iter().map(|n| find(n).unwrap().subckt()).collect();
        std::fs::write(&d, format!("* {name}\n{subs}{body}.end\n")).unwrap();
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["-b", d.to_str().unwrap(), "--no-ltspice-lib"])
            .output_timeout()
            .expect("spawn fastspice");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{name}: {err}");
        let raw = std::fs::read(d.with_extension("raw")).expect("raw written");
        fs_out::raw::read_raw(&raw)
            .expect("raw readable")
            .plots
            .remove(0)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        // FS_KEEP_DECKS=1: leave the decks and raw files for a comparison with LTspice
        if std::env::var_os("FS_KEEP_DECKS").is_none() {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }
}

type C = (f64, f64);
fn mag(z: C) -> f64 {
    fs_libm::hypot(z.0, z.1)
}
fn deg(z: C) -> f64 {
    fs_libm::atan2(z.1, z.0).to_degrees()
}
fn near(what: &str, x: f64, want: f64, rel: f64) {
    assert!(
        (x - want).abs() <= rel * want.abs(),
        "{what}: {x:.5e}, wanted {want:.5e} +-{} %",
        rel * 100.0
    );
}
fn within(what: &str, x: f64, lo: f64, hi: f64) {
    assert!(
        x >= lo && x <= hi,
        "{what}: {x:.5e} not in {lo:.5e} .. {hi:.5e}"
    );
}
/// 1 / sum(1 / z)
fn par(zs: &[C]) -> C {
    let (mut g, mut b) = (0.0, 0.0);
    for z in zs {
        let d = z.0 * z.0 + z.1 * z.1;
        g += z.0 / d;
        b -= z.1 / d;
    }
    let d = g * g + b * b;
    (g / d, -b / d)
}
fn wires(n: &Net) -> usize {
    n.pins.iter().filter(|p| p.starts_with("eut")).count()
}
fn named(stem: &str) -> Vec<&'static Net> {
    let v: Vec<&Net> = catalog()
        .iter()
        .filter(|n| n.name.starts_with(stem))
        .collect();
    assert!(!v.is_empty());
    v
}
/// `X1` with every pin on a node of its own name (`ref` = 0).
fn inst(n: &Net, params: &str) -> String {
    let nodes: Vec<&str> = n
        .pins
        .iter()
        .map(|p| if *p == "ref" { "0" } else { p })
        .collect();
    format!("X1 {} {} {params}\n", nodes.join(" "), n.name)
}
/// All supply-side wires to ground through `r`.
fn supply(n: &Net, r: &str) -> String {
    (1..=wires(n))
        .map(|k| format!("Rs{k} ae{k} 0 {r}\n"))
        .collect()
}
/// All EUT wires joined to `node` through 1 mohm.
fn joined(n: &Net, node: &str) -> String {
    (1..=wires(n))
        .map(|k| format!("Rj{k} eut{k} {node} 1m\n"))
        .collect()
}
const AC_RF: &str = ".ac dec 10 150k 230meg\n";
/// The range of the asymmetric artificial networks; above it their unbalance grows on.
const AC_AAN: &str = ".ac dec 10 150k 30meg\n";

#[test]
fn v_networks_meet_their_impedance() {
    let dir = Dir::new("lisn");
    let list: String = c16::V50U_POINTS
        .iter()
        .map(|p| format!(" {:e}", p.0))
        .collect();
    for n in named("lisn_50u") {
        for k in 1..=wires(n) {
            for (state, r) in [("supply connected", "1m"), ("supply open", "1g")] {
                let deck = format!(
                    "{}{}I1 0 eut{k} AC 1\n.ac list{list}\n",
                    inst(n, ""),
                    supply(n, r)
                );
                let p = dir.run(&format!("{}_{k}_{r}", n.name), &[n.name], &deck);
                let z = common::complex(&p, &format!("v(eut{k})"));
                let rx = if wires(n) == 1 {
                    "v(rx)".to_string()
                } else {
                    format!("v(rx{k})")
                };
                let m = common::complex(&p, &rx);
                for (i, &(f, zt, ph)) in c16::V50U_POINTS.iter().enumerate() {
                    let what = format!("{} wire {k}, {state}, {f:e} Hz", n.name);
                    eprintln!(
                        "{what}: {:.3} ohm {:.2} deg (table {zt} {ph})",
                        mag(z[i]),
                        deg(z[i])
                    );
                    within(
                        &what,
                        mag(z[i]),
                        zt * (1.0 - c16::V50U_TOL.0),
                        zt * (1.0 + c16::V50U_TOL.0),
                    );
                    within(&what, deg(z[i]), ph - c16::V50U_TOL.1, ph + c16::V50U_TOL.1);
                    if r == "1m" && f <= 150e3 {
                        near(&what, mag(z[i]), zt, 0.015);
                        within(&what, deg(z[i]), ph - 0.5, ph + 0.5);
                    }
                    // the receiver port shows the EUT voltage: 0.03 dB
                    within(&what, mag(m[i]) / mag(z[i]), 0.9965, 1.0001);
                }
            }
        }
    }
    for n in named("lisn_5u") {
        let deck = format!(
            "{}{}I1 0 eut1 AC 1\n.ac dec 10 150k 108meg\n",
            inst(n, ""),
            supply(n, "1m")
        );
        let p = dir.run(n.name, &[n.name], &deck);
        let f = common::complex(&p, "frequency");
        for (z, f) in common::complex(&p, "v(eut1)").iter().zip(f) {
            let r = if n.name.contains("_1r_") {
                c16::V5U_R1
            } else {
                0.0
            };
            let want = mag(par(&[(c16::RX_R, 0.0), (r, 2.0 * PI * f.0 * c16::V5U_L)]));
            near(&format!("{} at {:e} Hz", n.name, f.0), mag(*z), want, 0.03);
        }
    }
}

#[test]
fn delta_network_and_aan() {
    let dir = Dir::new("aan");
    let d = find("lisn_delta").unwrap();
    for (mode, src, want) in [
        ("cm", "I1 0 eut1 AC 0.5\nI2 0 eut2 AC 0.5\n", c16::DELTA_ZCM),
        ("dm", "I1 eut2 eut1 AC 1\n", c16::DELTA_ZDM),
    ] {
        let p = dir.run(
            mode,
            &[d.name],
            &format!(
                "{}{}{src}.ac dec 10 150k 30meg\n",
                inst(d, ""),
                supply(d, "1m")
            ),
        );
        let (a, b) = (
            common::complex(&p, "v(eut1)"),
            common::complex(&p, "v(eut2)"),
        );
        let shown = common::complex(&p, &format!("v({mode})"));
        for i in 0..a.len() {
            let v = if mode == "cm" {
                ((a[i].0 + b[i].0) / 2.0, (a[i].1 + b[i].1) / 2.0)
            } else {
                (a[i].0 - b[i].0, a[i].1 - b[i].1)
            };
            near(&format!("delta {mode} point {i}"), mag(v), want, 0.02);
            near(
                &format!("delta output {mode} point {i}"),
                mag(shown[i]),
                mag(v),
                0.002,
            );
        }
    }
    for n in named("aan_") {
        let w = wires(n);
        let cat: u8 = n.name.rsplit("cat").next().unwrap().parse().unwrap();
        let lcl = c16::AAN_LCL_DB.iter().find(|c| c.0 == cat).unwrap().1;
        // common mode, other side shorted and open
        for r in ["1m", "1g"] {
            let p = dir.run(
                &format!("{}_{r}", n.name),
                &[n.name],
                &format!(
                    "{}{}{}I1 0 j AC 1\n{AC_AAN}",
                    inst(n, ""),
                    supply(n, r),
                    joined(n, "j")
                ),
            );
            let rx = common::complex(&p, "v(rx)");
            let f = common::complex(&p, "frequency");
            for (i, z) in common::complex(&p, "v(j)").iter().enumerate() {
                // 150 ohm in parallel with the unbalance of every pair: a conductance y that grows
                // with frequency, from the loss: V / E = 150 / 175 x y x 25
                let zcm = c16::AAN_ZCM;
                let y =
                    fs_libm::pow(10.0, -lcl / 20.0) * (zcm + 25.0) / zcm / 25.0 * (w / 2) as f64;
                let b = y * f[i].0 / c16::AAN_LCL_CORNER;
                let want = 1.0 / mag((1.0 / zcm + y, b));
                let what = format!("{} common mode, supply {r}, {:e} Hz", n.name, f[i].0);
                near(&what, mag(*z), want, 0.01);
                within(&what, mag(*z), 130.0, 170.0);
                near(
                    &format!("{} V(rx) point {i}", n.name),
                    mag(rx[i]),
                    mag(*z),
                    0.005,
                );
            }
        }
        // unbalance: a source behind 50 ohm into each wire of a pair, 100 ohm at the far end
        for pair in 1..=w / 2 {
            let (a, b) = (2 * pair - 1, 2 * pair);
            let deck = format!(
                "{}V1 e 0 AC 1\nRa e eut{a} 50\nRb e eut{b} 50\nRl ae{a} ae{b} 100\n.ac list 150k 1meg 5meg 30meg\n",
                inst(n, "")
            );
            let mut deck = deck;
            for k in (1..=w).filter(|k| *k != a && *k != b) {
                // the other pairs: ended, but free of ground
                deck += &format!("Ro{k} eut{k} o 50\nRq{k} ae{k} o 50\n");
            }
            let p = dir.run(&format!("{}_lcl{pair}", n.name), &[n.name], &deck);
            let f = common::complex(&p, "frequency");
            let (va, vb) = (
                common::complex(&p, &format!("v(eut{a})")),
                common::complex(&p, &format!("v(eut{b})")),
            );
            for i in 0..f.len() {
                let got = -20.0 * fs_libm::log10(mag((va[i].0 - vb[i].0, va[i].1 - vb[i].1)));
                let x = f[i].0 / c16::AAN_LCL_CORNER;
                let want = lcl - 10.0 * fs_libm::log10(1.0 + x * x);
                eprintln!(
                    "{} pair {pair} {:e} Hz: LCL {got:.2} dB (wanted {want:.2})",
                    n.name, f[i].0
                );
                within(&format!("{} LCL", n.name), got, want - 0.5, want + 0.5);
            }
        }
    }
}

/// The signal between the wires of a balanced pair passes unchanged: 100 ohm source and load.
#[test]
fn balanced_networks_do_not_load_the_signal() {
    let dir = Dir::new("dm");
    for n in named("aan_").into_iter().chain(named("cdn_t")) {
        let src = if n.pins.contains(&"src") {
            "Vs src 0 0\n"
        } else {
            ""
        };
        let deck = format!(
            "{}{src}V1 a b AC 1\nRa a ae1 50\nRb b ae2 50\nRl eut1 eut2 100\nRg b 0 1meg\n{}.ac dec 5 1k {}\n",
            inst(n, ""),
            (3..=wires(n))
                .map(|k| format!("Rx{k} eut{k} 0 50\nRy{k} ae{k} 0 50\n"))
                .collect::<String>(),
            if n.name.starts_with("aan") {
                "30meg"
            } else {
                "1g"
            }
        );
        let p = dir.run(n.name, &[n.name], &deck);
        let (a, b) = (
            common::complex(&p, "v(eut1)"),
            common::complex(&p, "v(eut2)"),
        );
        for i in 0..a.len() {
            near(
                &format!("{} signal, point {i}", n.name),
                mag((a[i].0 - b[i].0, a[i].1 - b[i].1)),
                0.5,
                0.01,
            );
        }
    }
}

#[test]
fn cdns_are_150_ohm_and_pass_the_generator_voltage() {
    let dir = Dir::new("cdn");
    for n in named("cdn_") {
        for r in ["1m", "1g"] {
            let p = dir.run(
                &format!("{}_{r}", n.name),
                &[n.name],
                &format!(
                    "{}{}{}Vs src 0 0\nI1 0 j AC 1\n{AC_RF}",
                    inst(n, ""),
                    supply(n, r),
                    joined(n, "j")
                ),
            );
            let z: Vec<f64> = common::complex(&p, "v(j)")
                .iter()
                .map(|z| mag(*z))
                .collect();
            let (lo, hi) = z.iter().fold((f64::MAX, 0.0f64), |a, &x| {
                (fs_spec::fmin(a.0, x), fs_spec::fmax(a.1, x))
            });
            eprintln!("{} other side {r}: {lo:.1} to {hi:.1} ohm", n.name);
            within(n.name, lo, 147.0, 153.0);
            within(n.name, hi, 147.0, 153.0);
            for (_, _, a, b) in s6::CDN_Z {
                assert!(lo >= a && hi <= b);
            }
        }
        // calibration: 1 V open circuit = 0.5 V into 150 ohm
        let p = dir.run(
            &format!("{}_emf", n.name),
            &[n.name],
            &format!(
                "{}{}{}Vs src 0 AC 1\nRl j 0 150\n{AC_RF}",
                inst(n, ""),
                supply(n, "1m"),
                joined(n, "j")
            ),
        );
        for (i, v) in common::complex(&p, "v(j)").iter().enumerate() {
            near(
                &format!("{} calibration, point {i}", n.name),
                mag(*v),
                0.5,
                0.03,
            );
        }
    }
}

/// In the jig with 150 ohm on both sides a clamp gives half the open-circuit voltage; the EM clamp
/// leaves the other side alone; without a drive both add next to nothing to the cable.
#[test]
fn clamps_are_calibrated_in_the_jig() {
    let dir = Dir::new("clamp");
    for (stem, there) in [("iclamp_", 0.5), ("emclamp_", 0.0)] {
        for n in named(stem) {
            let far: String = (1..=wires(n))
                .map(|k| format!("Rf{k} ae{k} k 1m\n"))
                .collect();
            let jig = format!("{}{far}{}Rk k 0 150\n", inst(n, ""), joined(n, "j"));
            let p = dir.run(
                &format!("{}_emf", n.name),
                &[n.name],
                &format!("{jig}Vs src 0 AC 1\nRl j 0 150\n{AC_RF}"),
            );
            for (j, k) in (common::complex(&p, "v(j)").iter()).zip(common::complex(&p, "v(k)")) {
                near(n.name, mag(*j), 0.5, 1e-3);
                assert!((mag(k) - there).abs() < 1e-3, "{}: {}", n.name, mag(k));
            }
            let p = dir.run(
                &format!("{}_z", n.name),
                &[n.name],
                &format!("{jig}Vs src 0 0\nI1 0 j AC 1\n{AC_RF}"),
            );
            for z in common::complex(&p, "v(j)") {
                near(n.name, mag(z), 150.0, 0.02);
            }
        }
    }
}

struct Wave {
    t: Vec<f64>,
    y: Vec<Vec<f64>>,
}
/// A generator at level `lv` from `t0` on, one instance per load; the load voltages from t0 on.
fn pulse(dir: &Dir, g: &str, lv: f64, t0: f64, loads: &[&str], stop: f64, step: f64) -> Wave {
    let mut deck = String::new();
    // the loop generators need the area of the loop (m2)
    let more = if g.starts_with("gen_hloop") {
        "loop_area=100"
    } else {
        ""
    };
    for (k, r) in loads.iter().enumerate() {
        deck += &format!("X{k} a{k} 0 {g} level={{lv}} t0={{ts}} {more}\nRl{k} a{k} 0 {r}\n");
    }
    deck += &format!(
        ".param lv={lv:e} ts={t0:e}\n.tran 0 {:e} 0 {step:e}\n",
        t0 + stop
    );
    let p = dir.run(&format!("{g}_{lv}_{}", loads.len()), &[g], &deck);
    let t: Vec<f64> = common::real(&p, "time").iter().map(|x| x.abs()).collect();
    let k0 = t.partition_point(|&x| x < t0);
    let y = (0..loads.len())
        .map(|k| {
            let y = common::real(&p, &format!("v(a{k})"));
            assert!(
                y[..k0].iter().all(|v| v.abs() <= 1e-6 * lv.abs()),
                "{g}: something happens before t0"
            );
            y[k0..].to_vec()
        })
        .collect();
    Wave {
        t: t[k0..].iter().map(|x| x - t0).collect(),
        y,
    }
}

/// Below 1 % (+ 0.1 % for the reading) of the peak from the generator's `duration` on.
fn over_in_time(g: &str, t: &[f64], y: &[f64]) {
    let peak = y.iter().fold(0.0f64, |a, b| fs_spec::fmax(a, b.abs()));
    let d = find(g).unwrap().duration();
    assert!(
        *t.last().unwrap() > 1.1 * d,
        "{g}: the run is too short for the check"
    );
    for (t, y) in t.iter().zip(y).filter(|p| *p.0 >= d) {
        assert!(
            y.abs() <= 0.011 * peak,
            "{g}: {y} at {t} after duration {d}"
        );
    }
}

#[test]
fn generators_meet_their_standards() {
    let dir = Dir::new("gen");
    let w = |t: &[f64], y: &[f64]| wave_params(t, y).expect("a pulse");
    // ESD, 4 levels, both polarities, into 2 ohm
    for kv in [2.0, 4.0, 6.0, 8.0, -4.0] {
        let r = pulse(
            &dir,
            "gen_esd_contact",
            kv * 1e3,
            5e-9,
            &["2", "1g"],
            400e-9,
            20e-12,
        );
        let s = kv.signum() / 2.0;
        let i: Vec<f64> = r.y[0].iter().map(|v| v * s).collect();
        let (p, kv) = (w(&r.t, &i), kv.abs());
        let (i30, i60) = (
            interp(&r.t, &i, p.t10 + 30e-9),
            interp(&r.t, &i, p.t10 + 60e-9),
        );
        eprintln!(
            "ESD {kv} kV: {:.2} A, {:.3} ns, {i30:.2} A, {i60:.2} A, open {:.0} V",
            p.peak,
            p.rise_10_90() * 1e9,
            r.y[1].last().unwrap()
        );
        // the standard allows 15 / 25 / 30 / 30 %
        near("ESD peak", p.peak, 3.75 * kv, 0.03);
        near("ESD rise", p.rise_10_90(), 0.8e-9, 0.05);
        near("ESD 30 ns", i30, 2.0 * kv, 0.05);
        near("ESD 60 ns", i60, kv, 0.05);
        near("ESD open", r.y[1].last().unwrap() * 2.0 * s, kv * 1e3, 0.01);
        over_in_time("gen_esd_contact", &r.t, &i);
    }
    let r = pulse(&dir, "gen_esd_air", 8e3, 5e-9, &["2"], 400e-9, 20e-12);
    let p = w(&r.t, &r.y[0]);
    eprintln!(
        "ESD air 8 kV: {:.2} A, {:.3} ns",
        p.peak / 2.0,
        p.rise_10_90() * 1e9
    );
    assert!(p.rise_10_90() > 0.8e-9 && p.peak / 2.0 < 30.0);
    over_in_time("gen_esd_air", &r.t, &r.y[0]);
    // burst
    let r = pulse(
        &dir,
        "gen_burst_pulse",
        2e3,
        20e-9,
        &["50", "1k"],
        1e-6,
        0.2e-9,
    );
    for (y, want, tw) in [
        (&r.y[0], 1e3, (35e-9, 65e-9)),
        (&r.y[1], 2e3 / 1.05, (35e-9, 150e-9)),
    ] {
        let p = w(&r.t, y);
        near("burst peak", p.peak, want, 0.03);
        near("burst rise", p.rise_10_90(), 5e-9, 0.3);
        within("burst width", p.width_50().unwrap(), tw.0, tw.1);
    }
    for (g, hz) in [("gen_burst_5k", 5e3), ("gen_burst_100k", 100e3)] {
        let r = pulse(&dir, g, -1e3, 3e-6, &["50"], 77.0 / hz, 1e-6);
        let y: Vec<f64> = r.y[0].iter().map(|v| -v).collect();
        let up: Vec<f64> = (1..y.len())
            .filter(|&k| y[k] >= 250.0 && y[k - 1] < 250.0)
            .map(|k| r.t[k])
            .collect();
        assert_eq!(up.len(), 75, "{g}");
        near(g, up[74] - up[0], 74.0 / hz, 1e-4);
    }
    // surge: open and short
    let r = pulse(&dir, "gen_surge", 1e3, 5e-6, &["1g", "1m"], 500e-6, 20e-9);
    let isc: Vec<f64> = r.y[1].iter().map(|v| v * 1e3).collect();
    let (v, i) = (w(&r.t, &r.y[0]), w(&r.t, &isc));
    near("surge V", v.peak, 1e3, 0.1);
    near("surge V front", v.front_voltage(), 1.2e-6, 0.3);
    near("surge V duration", v.width_50().unwrap(), 50e-6, 0.2);
    near("surge I", i.peak, 500.0, 0.1);
    near("surge I front", i.front_current(), 8e-6, 0.2);
    near("surge I duration", 1.18 * i.width_50().unwrap(), 20e-6, 0.2);
    over_in_time("gen_surge", &r.t, &r.y[0]);
    for (g, ohm) in [("gen_telecom", 40.0), ("gen_telecom_line", 15.0)] {
        let r = pulse(
            &dir,
            g,
            1e3,
            10e-6,
            &["1g", if ohm == 40.0 { "1m" } else { "25" }],
            6e-3,
            0.5e-6,
        );
        let v = w(&r.t, &r.y[0]);
        near(g, v.peak, 1e3, 0.1);
        near(g, v.front_voltage(), 10e-6, 0.3);
        near(g, v.width_50().unwrap(), 700e-6, 0.2);
        let i: Vec<f64> = r.y[1]
            .iter()
            .map(|v| if ohm == 40.0 { v * 1e3 } else { v / 25.0 })
            .collect();
        near(g, w(&r.t, &i).peak, 25.0, 0.1);
        over_in_time(g, &r.t, &r.y[0]);
    }
}

/// Largest |y| in each half period around the peaks after the first.
fn peaks(t: &[f64], y: &[f64], f: f64, n: usize) -> Vec<f64> {
    let first = wave_params(t, y).unwrap().t_peak;
    (0..n)
        .map(|j| {
            let c = first + 0.5 * j as f64 / f;
            t.iter()
                .zip(y)
                .filter(|p| (*p.0 - c).abs() < 0.25 / f)
                .fold(0.0f64, |a, p| fs_spec::fmax(a, p.1.abs()))
        })
        .collect()
}

#[test]
fn oscillating_generators() {
    let dir = Dir::new("osc");
    for (k, r_out) in s12::IMPEDANCE.into_iter().enumerate() {
        let g = ["gen_ring_12", "gen_ring_30"][k];
        let r = pulse(&dir, g, 2e3, 1e-6, &["1g", "1m"], 60e-6, 20e-9);
        let v = wave_params(&r.t, &r.y[0]).unwrap();
        let p = peaks(&r.t, &r.y[0], s12::FREQ, 5);
        eprintln!(
            "{g}: {:.0} V, {:.3} us, peaks {p:.0?}, short {:.1} A",
            v.peak,
            v.rise_10_90() * 1e6,
            wave_params(&r.t, &r.y[1]).unwrap().peak * 1e3
        );
        near(g, v.peak, 2e3, 0.01);
        near(g, v.rise_10_90(), s12::RISE, 0.05);
        near(
            g,
            wave_params(&r.t, &r.y[1]).unwrap().peak * 1e3,
            2e3 / r_out,
            0.01,
        );
        within(g, p[1] / p[0], s12::PEAK2.0, s12::PEAK2.1);
        for j in 2..5 {
            within(g, p[j] / p[j - 1], s12::PEAK_NEXT.0, s12::PEAK_NEXT.1);
        }
        over_in_time(g, &r.t, &r.y[0]);
    }
    for (k, f) in s18::FREQ.into_iter().enumerate() {
        let g = [
            "gen_dosc_100k",
            "gen_dosc_1m",
            "gen_dosc_3m",
            "gen_dosc_10m",
            "gen_dosc_30m",
        ][k];
        let (rise, r_out) = if k < 2 {
            (s18::RISE.0, s18::IMPEDANCE.0)
        } else {
            (s18::RISE.1, s18::IMPEDANCE.1)
        };
        let r = pulse(
            &dir,
            g,
            1e3,
            0.1 / f,
            &["1g", "1m"],
            25.0 / f,
            fs_spec::fmin(0.01 / f, rise / 20.0),
        );
        let v = wave_params(&r.t, &r.y[0]).unwrap();
        let p = peaks(&r.t, &r.y[0], f, 10);
        eprintln!(
            "{g}: {:.0} V, {:.2} ns, fifth {:.0}, tenth {:.0}",
            v.peak,
            v.rise_10_90() * 1e9,
            p[4],
            p[9]
        );
        near(g, v.peak, 1e3, 0.01);
        near(g, v.rise_10_90(), rise, 0.05);
        near(
            g,
            wave_params(&r.t, &r.y[1]).unwrap().peak * 1e3,
            1e3 / r_out,
            0.01,
        );
        assert!(
            p[4] > s18::DECAY * p[0] && p[9] < s18::DECAY * p[0],
            "{g}: {p:?}"
        );
        over_in_time(g, &r.t, &r.y[0]);
    }
}

/// The output is linear in `level`, and nothing at 0.
#[test]
fn generators_are_linear_in_level() {
    let dir = Dir::new("lin");
    for g in named("gen_")
        .into_iter()
        .filter(|g| !g.name.starts_with("gen_burst_5k") && g.name != "gen_burst_100k")
    {
        let stop = g.duration() / 3.0;
        let at = |lv: f64| pulse(&dir, g.name, lv, stop / 10.0, &["50"], stop, stop / 2000.0);
        let (a, b, z) = (at(1000.0), at(-3000.0), at(0.0));
        assert!(
            z.y[0].iter().all(|v| v.abs() < 1e-9),
            "{}: level 0 is not silent",
            g.name
        );
        let peak = a.y[0].iter().fold(0.0f64, |m, v| fs_spec::fmax(m, v.abs()));
        assert!(peak > 10.0, "{}", g.name);
        for i in 1..50 {
            let t = stop * i as f64 / 50.0;
            let (x, y) = (interp(&a.t, &a.y[0], t), interp(&b.t, &b.y[0], t));
            assert!(
                (x + y / 3.0).abs() < 0.005 * peak,
                "{} at {t:e}: {x} and {y}",
                g.name
            );
        }
    }
}

/// Peak, front, width of the pulse at `node` with the EUT wires joined there through 1 mohm.
struct Shot {
    t: Vec<f64>,
    v: Vec<f64>,
}
#[allow(clippy::too_many_arguments)]
fn shot(
    dir: &Dir,
    tag: &str,
    net: &Net,
    gen_: &str,
    lv: f64,
    params: &str,
    rest: &str,
    probe: &str,
    stop: f64,
    step: f64,
) -> Shot {
    let ret = if net.pins.contains(&"ret") {
        "ret"
    } else {
        "0"
    };
    let deck = format!(
        "{}Xg src {ret} {gen_} level={lv:e}\n{rest}.tran 0 {stop:e} 0 {step:e}\n",
        inst(net, params)
    );
    let p = dir.run(&format!("{}_{tag}", net.name), &[net.name, gen_], &deck);
    Shot {
        t: common::real(&p, "time").iter().map(|x| x.abs()).collect(),
        v: common::real(&p, probe).to_vec(),
    }
}

/// Exact solution of the clamp's two coupled lines (no sections; own script, not the simulator:
/// generator 50 ohm + 10 nF, cable 50 ohm at both ends), for clamp to cable `cc`:
/// |V| at the EUT end and at the other end at 1, 10, 30, 100 MHz for 1 V open circuit, and the
/// peaks of the 5/50 ns pulse at 2 kV.
struct ClampRef {
    cc: &'static str,
    eut: [f64; 4],
    ae: [f64; 4],
    peaks: [f64; 2],
}
const CLAMP: [ClampRef; 2] = [
    ClampRef {
        cc: "100p",
        eut: [0.01551, 0.15504, 0.36576, 0.42843],
        ae: [0.01549, 0.13731, 0.20458, 0.17859],
        peaks: [539.0, 292.0],
    },
    ClampRef {
        cc: "200p",
        eut: [0.03061, 0.24262, 0.39652, 0.43823],
        ae: [0.03058, 0.22088, 0.24354, 0.20492],
        peaks: [630.0, 378.0],
    },
];

#[test]
fn burst_coupling() {
    let dir = Dir::new("burst");
    for n in named("burst_cdn_") {
        // all wires together into 50 ohm: half the set voltage, 5/50 ns
        let rest = format!("{}{}Rl j 0 50\n", joined(n, "j"), supply(n, "1m"));
        let s = shot(
            &dir,
            "cal",
            n,
            "gen_burst_pulse",
            4e3,
            "",
            &rest,
            "v(j)",
            1e-6,
            0.2e-9,
        );
        let w = wave_params(&s.t, &s.v).unwrap();
        eprintln!(
            "{}: {:.0} V, {:.2} ns, {:.1} ns",
            n.name,
            w.peak,
            w.rise_10_90() * 1e9,
            w.width_50().unwrap() * 1e9
        );
        near(n.name, w.peak, 2e3, 0.1);
        near(n.name, w.rise_10_90(), 5e-9, 0.3);
        near(n.name, w.width_50().unwrap(), 50e-9, 0.3);
        // the rest on the supply side, a supply of 50 ohm per wire
        let rest = format!("{}{}Rl j 0 1g\n", joined(n, "j"), supply(n, "50"));
        let s = shot(
            &dir,
            "rest",
            n,
            "gen_burst_pulse",
            4e3,
            "",
            &rest,
            "v(ae1)",
            1e-6,
            0.2e-9,
        );
        let m = s.v.iter().fold(0.0f64, |a, v| fs_spec::fmax(a, v.abs()));
        eprintln!("{}: {m:.0} V left on the supply side at 4 kV", n.name);
        assert!(
            m <= s4::CDN_RESIDUAL * 4e3,
            "{}: {m} V on the supply side",
            n.name
        );
    }
    for n in named("burst_clamp_") {
        // 50 ohm at both ends of the cable, for all wires together
        let w = wires(n);
        let far: String = (1..=w).map(|k| format!("Rs{k} ae{k} f 1m\n")).collect();
        let ends = format!("{}{far}Rl j 0 50\nRf f 0 50\n", joined(n, "j"));
        for r in &CLAMP {
            let cc = format!("cc={}", r.cc);
            let deck = format!(
                "{}{ends}V1 g 0 AC 1\nR1 g h 50\nC1 h src 10n\n.ac list 1meg 10meg 30meg 100meg\n",
                inst(n, &cc)
            );
            let p = dir.run(&format!("{}_ac{}", n.name, r.cc), &[n.name], &deck);
            for (probe, want) in [("v(j)", r.eut), ("v(f)", r.ae)] {
                for (v, want) in common::complex(&p, probe).iter().zip(want) {
                    eprintln!("{} {cc} {probe}: {:.5} (exact {want})", n.name, mag(*v));
                    near("clamp against the exact lines", mag(*v), want, 0.03);
                }
            }
            for (probe, want) in [("v(j)", r.peaks[0]), ("v(f)", r.peaks[1])] {
                let tag = format!("{}{}", r.cc, &probe[2..3]);
                let s = shot(
                    &dir,
                    &tag,
                    n,
                    "gen_burst_pulse",
                    2e3,
                    &cc,
                    &ends,
                    probe,
                    0.3e-6,
                    0.1e-9,
                );
                let m = s.v.iter().fold(0.0f64, |a, v| fs_spec::fmax(a, v.abs()));
                eprintln!(
                    "{} {cc} {probe}: 2 kV set, peak {m:.0} V (exact {want})",
                    n.name
                );
                near("clamp pulse", m, want, 0.03);
            }
        }
    }
}

#[test]
fn surge_coupling() {
    let dir = Dir::new("surge");
    // (net, generator, Isc per V, front I, duration I x factor, tolerances)
    let cases = [
        ("surge_cdn_ll", "gen_surge", 1.0 / 2.0, 0.10),
        ("surge_cdn_ll_3", "gen_surge", 1.0 / 2.0, 0.10),
        ("surge_cdn_ll_5", "gen_surge", 1.0 / 2.0, 0.10),
        ("surge_cdn_lg_1", "gen_surge", 1.0 / 12.0, 0.10),
        ("surge_cdn_lg_2", "gen_surge", 1.0 / 12.0, 0.10),
        ("surge_cdn_lg_3", "gen_surge", 1.0 / 12.0, 0.10),
        ("surge_cdn_lg_4", "gen_surge", 1.0 / 12.0, 0.10),
        ("surge_cdn_lg_5", "gen_surge", 1.0 / 12.0, 0.10),
        ("surge_cdn_signal_1", "gen_surge", 87.0 / 4e3, 0.20),
        ("surge_cdn_signal_4", "gen_surge", 87.0 / 4e3, 0.20),
        ("surge_cdn_arrestor_1", "gen_surge", 95.0 / 4e3, 0.20),
        ("surge_cdn_arrestor_4", "gen_surge", 95.0 / 4e3, 0.20),
    ];
    for (name, g, per_volt, tol) in cases {
        let n = find(name).unwrap();
        let ret = if n.pins.contains(&"ret") {
            "Rt eut2 0 1\n"
        } else {
            ""
        };
        let lo = if ret.is_empty() { "0" } else { "eut2" };
        for (state, r) in [("supply open", "1g"), ("supply connected", "1m")] {
            let open = format!("{ret}{}Rl eut1 {lo} 1g\n", supply(n, r));
            let v = shot(
                &dir,
                &format!("oc{r}"),
                n,
                g,
                4e3,
                "",
                &open,
                "v(eut1)",
                200e-6,
                50e-9,
            );
            let short = format!("{ret}{}Rl eut1 {lo} 1m\n", supply(n, r));
            let i = shot(
                &dir,
                &format!("sc{r}"),
                n,
                g,
                4e3,
                "",
                &short,
                "i(rl)",
                200e-6,
                50e-9,
            );
            let (wv, wi) = (
                wave_params(&v.t, &v.v).unwrap(),
                wave_params(&i.t, &i.v).unwrap(),
            );
            eprintln!(
                "{name}, {state}: {:.0} V {:.2}/{:.1} us, {:.1} A {:.2}/{:.1} us",
                wv.peak,
                wv.front_voltage() * 1e6,
                wv.width_50().unwrap_or(f64::NAN) * 1e6,
                wi.peak,
                wi.front_current() * 1e6,
                wi.width_50().unwrap_or(f64::NAN) * 1e6
            );
            near(name, wv.peak, 4e3, 0.10);
            near(name, wv.front_voltage(), 1.2e-6, 0.30);
            near(name, wi.peak, 4e3 * per_volt, tol);
            // Table 4: L-L 50 +10/-10, L-G 50 +10/-25 us
            if r == "1g" {
                match name {
                    x if x.starts_with("surge_cdn_ll") => {
                        within(name, wv.width_50().unwrap(), 40e-6, 60e-6)
                    }
                    x if x.starts_with("surge_cdn_lg") => {
                        within(name, wv.width_50().unwrap(), 25e-6, 60e-6)
                    }
                    _ => {}
                }
            }
        }
    }
    // A.3.1: both wires alike, 25 ohm each
    let n = find("surge_cdn_telecom").unwrap();
    near("25 ohm per wire", s5::TELECOM_R, 25.0, 0.0);
    for (what, load, probe, lo, hi) in [
        (
            "open",
            "Ra eut1 0 100k\nRb eut2 0 100k\n",
            "v(eut1)",
            3.6e3,
            4.4e3,
        ),
        (
            "one wire shorted",
            "Ra eut1 0 1m\nRb eut2 0 100k\n",
            "i(ra)",
            90.0,
            110.0,
        ),
    ] {
        let s = shot(
            &dir,
            &what.replace(' ', "_"),
            n,
            "gen_telecom_line",
            4e3,
            "",
            &format!("{load}{}", supply(n, "1g")),
            probe,
            2e-3,
            0.5e-6,
        );
        let w = wave_params(&s.t, &s.v).unwrap();
        eprintln!(
            "surge_cdn_telecom {what}: {:.1}, 50 % width {:.0} us",
            w.peak,
            w.width_50().unwrap_or(f64::NAN) * 1e6
        );
        within(what, w.peak, lo, hi);
    }
}

/// Ring wave and damped waves through their networks: the open voltage and the short current are
/// those of the generator, with the supply connected or not.
#[test]
fn oscillating_coupling() {
    let dir = Dir::new("osccdn");
    for (stem, gen_, f, ohm) in [
        ("ring_cdn_", "gen_ring_12", 100e3, 12.0),
        ("dosc_cdn_ll", "gen_dosc_100k", 100e3, 200.0),
        ("dosc_cdn_slow_", "gen_dosc_100k", 100e3, 200.0),
        ("dosc_cdn_slow_", "gen_dosc_1m", 1e6, 200.0),
        ("dosc_cdn_fast_", "gen_dosc_3m", 3e6, 50.0),
        ("dosc_cdn_fast_", "gen_dosc_30m", 30e6, 50.0),
    ] {
        for n in named(stem) {
            // between the wires 1 and 2, onto wire 1, or onto all of them
            let pair = n.pins.contains(&"ret");
            let one = pair || n.name.contains("_lg_");
            let (ends, probe, lo) = match (pair, one) {
                (true, _) => ("Rt eut2 0 1\n".to_string(), "v(eut1)", "eut2"),
                (_, true) => (String::new(), "v(eut1)", "0"),
                _ => (joined(n, "j"), "v(j)", "0"),
            };
            let hot = &probe[2..probe.len() - 1];
            for (state, r) in [("supply open", "1g"), ("supply connected", "1m")] {
                let peak = |load: &str, probe: &str| {
                    let rest = format!("{ends}{}Rl {hot} {lo} {load}\n", supply(n, r));
                    let tag = format!("{gen_}_{r}_{load}");
                    let (stop, step) = (4.0 / f, 0.005 / f);
                    let s = shot(&dir, &tag, n, gen_, 1e3, "", &rest, probe, stop, step);
                    s.v.iter().fold(0.0f64, |a, v| fs_spec::fmax(a, v.abs()))
                };
                let (v, i) = (peak("1g", probe), peak("1m", "i(rl)"));
                eprintln!("{} {gen_}, {state}: {v:.0} V, {i:.2} A", n.name);
                // the decoupling takes a part of the open voltage at the lowest frequency
                near(n.name, v, 1e3, 0.05);
                near(n.name, i, 1e3 / ohm, 0.03);
            }
        }
    }
}

/// The arrestor keeps a quiet line free: a 5 V signal sees no load before the surge.
#[test]
fn arrestor_is_open_without_a_surge() {
    let dir = Dir::new("arr");
    let n = find("surge_cdn_arrestor_1").unwrap();
    let s = shot(
        &dir,
        "quiet",
        n,
        "gen_surge",
        0.0,
        "",
        "V1 s 0 SIN(0 5 10k)\nR1 s eut1 10k\nRs1 ae1 0 1g\n",
        "v(eut1)",
        300e-6,
        0.5e-6,
    );
    let m = s.v.iter().fold(0.0f64, |a, v| fs_spec::fmax(a, v.abs()));
    near("signal", m, 5.0, 0.01);
}

#[test]
fn command_writes_the_files() {
    let dir = Dir::new("cmd");
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["networks", "write", "all", "-o", dir.0.to_str().unwrap()])
        .output_timeout()
        .unwrap();
    assert!(out.status.success());
    for n in catalog() {
        let text = std::fs::read_to_string(dir.0.join(format!("{}.lib", n.name))).unwrap();
        assert_eq!(text, n.lib_text());
    }
}

/// Peak voltage, mains frequency, angle at time 0 (0 Hz: DC).
type Supply = (f64, f64, f64);

/// The voltage at the board behind the `dip` network, with `load` from `eut1` to 0.
fn dipped(dir: &Dir, tag: &str, (v, f, ph0): Supply, params: &str, load: &str, stop: f64) -> Shot {
    let src = if f > 0.0 {
        format!("Vm ae1 0 SINE(0 {v} {f} 0 0 {ph0})\n")
    } else {
        format!("Vm ae1 0 {v}\n")
    };
    let deck = format!(
        "X1 eut1 ae1 0 dip freq={f} ph0={ph0} {params}\n{src}{load}.tran 0 {stop:e} 0 {:e}\n.options plotwinsize=0\n",
        stop / 4000.0
    );
    let p = dir.run(tag, &["dip"], &deck);
    Shot {
        t: common::real(&p, "time").iter().map(|x| x.abs()).collect(),
        v: common::real(&p, "v(eut1)").to_vec(),
    }
}

/// First time after `from` where the straight line between the points passes `y`.
fn passes(s: &Shot, from: f64, y: f64) -> f64 {
    let i = (1..s.t.len())
        .find(|&i| {
            s.t[i - 1] >= from && (s.v[i - 1] - y) * (s.v[i] - y) <= 0.0 && s.v[i] != s.v[i - 1]
        })
        .expect("level reached");
    s.t[i - 1] + (y - s.v[i - 1]) / (s.v[i] - s.v[i - 1]) * (s.t[i] - s.t[i - 1])
}

/// Level, edges, overshoot and length on a DC supply with the load of the standards.
#[test]
fn dips_dc() {
    let dir = Dir::new("dipdc");
    let load = format!("Rl eut1 0 {}\n", s29::LOAD_ESTIMATE);
    let (t0, hold) = (1e-3, 2e-3);
    for (level, open) in [(30.0, 0), (60.0, 0), (100.0, 0), (100.0, 1), (-20.0, 0)] {
        let tag = format!("dc_{level}_{open}");
        let par = format!("level={level} t0={t0} hold={hold} open={open}");
        let s = dipped(&dir, &tag, (24.0, 0.0, 0.0), &par, &load, 5e-3);
        let (a, b) = (24.0, 24.0 * (1.0 - level / 100.0));
        let at = |x: f64| a + x * (b - a);
        let edge =
            |from: f64, lo: f64, hi: f64| passes(&s, from, at(hi)) - passes(&s, from, at(lo));
        let (fall, rise) = (edge(0.0, 0.1, 0.9), edge(t0 + hold, 0.9, 0.1));
        let long = passes(&s, t0 + hold, at(0.5)) - passes(&s, 0.0, at(0.5));
        eprintln!("{tag}: fall {fall:.3e} rise {rise:.3e} length {long:.6e}");
        for e in [fall, rise] {
            within(&tag, e, s29::EDGE_ESTIMATE.0, s29::EDGE_ESTIMATE.1);
            within(&tag, e, s11::EDGE.0, s11::EDGE.1);
            near(&tag, e, 2e-6, 0.02);
        }
        near(&tag, long, hold, 2e-3);
        let (lo, hi) = (fs_spec::fmin(a, b), fs_spec::fmax(a, b));
        let most = 0.001 * (hi - lo);
        for (t, v) in s.t.iter().zip(&s.v) {
            within(&format!("{tag} at {t:e} s"), *v, lo - most, hi + most);
        }
        near(&tag, interp(&s.t, &s.v, 0.9e-3), a, 1e-6);
        near(&tag, interp(&s.t, &s.v, 4.0e-3), a, 1e-6);
        let v = interp(&s.t, &s.v, t0 + 0.5 * hold);
        assert!((v - b).abs() < 5e-3, "{tag}: {v}, wanted {b}");
    }
    // level 0: nothing at all
    let s = dipped(&dir, "dc_0", (24.0, 0.0, 0.0), "level=0 t0=1m", &load, 5e-3);
    assert!(s.v.iter().all(|v| (v - 24.0).abs() < 1e-9));
    let s = dipped(
        &dir,
        "dc_0_open",
        (24.0, 0.0, 0.0),
        "level=0 t0=1m open=1",
        &load,
        5e-3,
    );
    assert!(s.v.iter().all(|v| (v - 24.0).abs() < 1e-9));
    // variation: 100 to 80 % in 1 ms, 1 ms there, back in 2 ms
    let par = "level=20 t0=0.5m fall=1m hold=1m rise=2m";
    let s = dipped(&dir, "dc_ramp", (24.0, 0.0, 0.0), par, &load, 5e-3);
    for (t, part) in [
        (0.5e-3, 1.0),
        (1.0e-3, 0.9),
        (1.5e-3, 0.8),
        (2.5e-3, 0.8),
        (3.5e-3, 0.9),
        (4.5e-3, 1.0),
    ] {
        near(
            &format!("ramp at {t:e}"),
            interp(&s.t, &s.v, t),
            24.0 * part,
            1e-3,
        );
    }
}

/// A board capacitor: the shorted source empties it, the open one leaves it to the load.
#[test]
fn interruption_low_impedance_and_open() {
    let dir = Dir::new("dipopen");
    let load = "Rw eut1 c 0.1\nCb c 0 100u\nRl c 0 100\n";
    for (open, want) in [(0, 0.0), (1, 24.0 * fs_libm::exp(-0.2))] {
        let par = format!("level=100 t0=1m hold=4m open={open}");
        let s = dipped(
            &dir,
            &format!("c_{open}"),
            (24.0, 0.0, 0.0),
            &par,
            load,
            6e-3,
        );
        let v = interp(&s.t, &s.v, 3e-3 + 2.5e-6);
        eprintln!("open={open}: {v} V after 2 ms");
        assert!((v - want).abs() < 0.03, "open={open}: {v}, wanted {want}");
    }
}

/// The start on the mains wave, and the wave during the dip.
#[test]
fn dips_ac() {
    let dir = Dir::new("dipac");
    let load = format!("Rl eut1 0 {}\n", s11::LOAD);
    for (peak, f) in [(325.27, 50.0), (169.71, 60.0)] {
        // t0 = one period: exactly on the angle 0 when ph0 = 0
        for (ph0, t0) in [(0.0, 1.0 / f), (30.0, 0.0123)] {
            for (phase, periods, level, open) in [
                (0.0, 0.5, 100.0, 0),
                (90.0, 1.0, 100.0, 1),
                (90.0, 0.5, 60.0, 0),
                (180.0, 0.5, 100.0, 1),
                (270.0, 1.0, 30.0, 0),
            ] {
                let tag = format!("ac{f}_{ph0}_{phase}_{level}_{open}");
                let hold = periods / f;
                let par =
                    format!("level={level} t0={t0:e} hold={hold:e} phase={phase} open={open}");
                let s = dipped(&dir, &tag, (peak, f, ph0), &par, &load, 4.0 / f);
                let whole = |t: f64| peak * fs_libm::sin(2.0 * PI * f * t + ph0.to_radians());
                // by hand: the first time from t0 on with this angle
                let mut start = (phase - ph0) / 360.0 / f;
                while start < t0 - 1e-9 {
                    start += 1.0 / f;
                }
                assert!(start < t0 + 1.0 / f);
                let k = 1.0 - level / 100.0;
                let mut first = None;
                for (&t, &v) in s.t.iter().zip(&s.v) {
                    let w = whole(t);
                    let inside = t > start + 3e-6 && t < start + 2.5e-6 + hold;
                    let outside = t < start || t > start + hold + 5.5e-6;
                    let slack = 2e-3 * peak;
                    if inside {
                        assert!(
                            (v - k * w).abs() < slack,
                            "{tag} at {t:e}: {v}, wanted {}",
                            k * w
                        );
                    } else if outside {
                        assert!((v - w).abs() < slack, "{tag} at {t:e}: {v}, wanted {w}");
                    }
                    if first.is_none() && (v - w).abs() > 0.02 * peak {
                        first = Some(t);
                    }
                    assert!(v.abs() <= peak * (1.0 + s11::OVERSHOOT));
                }
                // first visible change: at a crest at once, at a zero within 2 % of the peak
                let err = (first.unwrap() - start) * f * 360.0;
                eprintln!("{tag}: starts {err:.3} degrees after the angle");
                within(&tag, err, 0.0, 0.5 * s11::PHASE_TOL);
            }
        }
    }
}

/// Reference impedance: the loop at 50 Hz, and a load step through to the flicker meter.
#[test]
fn flicker_reference_impedance() {
    use fs_analysis::flicker::{Observe, Sequence, State, analyze, half_cycle_rms, lamp};
    let dir = Dir::new("zref");
    let (p, n) = (s33::ZREF_PHASE, s33::ZREF_NEUTRAL);
    for name in ["zref_2", "zref_4"] {
        let net = find(name).unwrap();
        let w = wires(net);
        for k in 1..w {
            let deck = format!(
                "{}{}I1 eut{w} eut{k} AC 1\n.ac list 50\n",
                inst(net, ""),
                supply(net, "1u")
            );
            let r = dir.run(&format!("{name}_{k}"), &[name], &deck);
            let (a, b) = (
                common::complex(&r, &format!("v(eut{k})"))[0],
                common::complex(&r, &format!("v(eut{w})"))[0],
            );
            near(name, a.0 - b.0, p.0 + n.0, 1e-4);
            near(name, a.1 - b.1, p.1 + n.1, 1e-4);
        }
    }
    // 23 ohm for 0.2 s behind the impedance: |23 / (23.4 + j0.25)|
    let deck = format!(
        "{}Vm ae1 ae2 SINE(0 325.26912 50)\nRg ae2 0 1u\nRl eut1 eut2 23\nBd d 0 V=V(eut1,eut2)\n.tran 0 0.2 0 20u\n.options plotwinsize=0\n",
        inst(find("zref_2").unwrap(), "")
    );
    let r = dir.run("load", &["zref_2"], &deck);
    let t: Vec<f64> = common::real(&r, "time").iter().map(|x| x.abs()).collect();
    let u = half_cycle_rms(&t, common::real(&r, "v(d)"), 50.0, 230.0, 0.1).unwrap();
    let want = 23.0 / fs_libm::hypot(23.0 + p.0 + n.0, p.1 + n.1);
    for x in &u {
        near("rms behind the impedance", x.1, want, 2e-4);
    }
    // on and off 39 times per minute: proportional to the change
    let drop = 1.0 - want;
    let seq = Sequence {
        states: vec![
            State::steady("off", 1.0),
            State {
                name: "on".into(),
                shape: u,
            },
        ],
        steps: vec![(0, 60.0 / 39.0), (1, 60.0 / 39.0)],
        repeat: true,
    };
    let f = analyze(&seq, lamp(50.0).unwrap(), Observe::Short).unwrap();
    near("Pst", f.pst[0], drop / 0.894e-2, 0.02);
    assert!((f.changes.dc - drop).abs() < 3e-4, "{:?}", f.changes);
}

/// Waves of the field solver's comparison: vertical?, elevation, azimuth.
fn sixteen_waves() -> Vec<(bool, f64, f64)> {
    [true, false]
        .into_iter()
        .flat_map(|v| [5.0, 45.0].map(|e| (v, e)))
        .flat_map(|(v, e)| [0.0, 60.0, 90.0, 180.0].map(|a| (v, e, a)))
        .collect()
}

fn line(
    length: f64,
    height: f64,
    radius: f64,
    (vertical, elevation, azimuth): (bool, f64, f64),
) -> Line {
    Line {
        length,
        height,
        conductor: Conductor::Wire { radius },
        wave: field::Wave {
            azimuth,
            elevation,
            vertical,
        },
    }
}

/// Runs `cases` = (line, load at eut1, load at ae1) side by side with 1 V/m; the currents in the
/// two loads of each case over the frequencies `f`.
fn field_currents(
    dir: &Dir,
    tag: &str,
    cases: &[(Line, f64, f64)],
    f: &[f64],
    fmax: f64,
) -> Vec<[Vec<f64>; 2]> {
    let mut deck = "Vs src 0 AC 1\n".to_string();
    for (i, (l, r1, r2)) in cases.iter().enumerate() {
        deck += &l.subckt(&format!("line{i}"), fmax).unwrap().0;
        deck += &format!("X{i} e{i} a{i} 0 src line{i}\nRe{i} e{i} 0 {r1}\nRa{i} a{i} 0 {r2}\n");
    }
    let list: String = f.iter().map(|f| format!(" {f:e}")).collect();
    let p = dir.run(tag, &[], &format!("{deck}.ac list{list}\n"));
    let amps = |node: String, r: f64| {
        common::complex(&p, &node)
            .iter()
            .map(|v| mag(*v) / r)
            .collect()
    };
    cases
        .iter()
        .enumerate()
        .map(|(i, c)| [amps(format!("v(e{i})"), c.1), amps(format!("v(a{i})"), c.2)])
        .collect()
}

/// The circuit against the closed solution of the same line equations (own script): length,
/// height, radius, loads, frequency, wave, currents.
#[test]
fn field_line_meets_the_line_equations() {
    let dir = Dir::new("fieldeq");
    type Case = (bool, f64, f64, f64, f64, f64, f64, f64, f64, f64, f64);
    let cases: [Case; 9] = [
        (
            true,
            0.0,
            0.0,
            1.0,
            0.05,
            5e-4,
            150.0,
            150.0,
            1e8,
            1.240494e-4,
            3.457013e-4,
        ),
        (
            true,
            0.0,
            180.0,
            1.0,
            0.05,
            5e-4,
            50.0,
            1e4,
            2.3e8,
            1.487120e-3,
            3.861211e-5,
        ),
        (
            true,
            45.0,
            0.0,
            1.5,
            0.05,
            1e-3,
            50.0,
            50.0,
            5.5e8,
            3.253572e-4,
            3.659204e-4,
        ),
        (
            true,
            30.0,
            60.0,
            1.0,
            0.01,
            5e-4,
            50.0,
            1e4,
            9e8,
            2.034239e-5,
            2.686841e-6,
        ),
        (
            false,
            45.0,
            90.0,
            1.0,
            0.05,
            5e-4,
            150.0,
            150.0,
            1.2e8,
            2.195886e-4,
            2.195886e-4,
        ),
        (
            false,
            5.0,
            60.0,
            2.0,
            0.05,
            5e-4,
            50.0,
            50.0,
            4e8,
            5.279675e-5,
            3.841221e-5,
        ),
        (
            false,
            30.0,
            -120.0,
            0.1,
            1e-3,
            1e-4,
            50.0,
            1e4,
            9e8,
            1.469287e-5,
            2.268193e-7,
        ),
        (
            true,
            60.0,
            30.0,
            0.1,
            2e-4,
            5e-5,
            50.0,
            50.0,
            1e9,
            1.605082e-6,
            3.696387e-6,
        ),
        (
            true,
            5.0,
            90.0,
            1.5,
            0.05,
            1e-3,
            1e4,
            150.0,
            3e7,
            7.964920e-6,
            3.870677e-4,
        ),
    ];
    for (i, (v, el, az, l, h, a, r1, r2, f, near_end, far_end)) in cases.into_iter().enumerate() {
        // also with sources enough for the highest frequency the rule allows
        for (k, fmax) in [f, 0.0999 * 299_792_458.0 / h].into_iter().enumerate() {
            if k == 1 && fmax > 3e9 {
                continue;
            }
            let c = [(line(l, h, a, (v, el, az)), r1, r2)];
            let i12 = &field_currents(&dir, &format!("eq{i}_{k}"), &c, &[f], fmax)[0];
            eprintln!(
                "case {i}: {:.6e} {:.6e} (wanted {near_end:.6e} {far_end:.6e})",
                i12[0][0], i12[1][0]
            );
            near(&format!("case {i} at eut1"), i12[0][0], near_end, 2e-3);
            near(&format!("case {i} at ae1"), i12[1][0], far_end, 2e-3);
        }
    }
}

/// Against the thin-wire field solver of the design (1 m, radius 0.5 mm): the largest current in
/// the load at eut1 over 16 waves and +-15 % of frequency. The errors that `rule` prints.
#[test]
fn field_line_against_the_field_solver() {
    let dir = Dir::new("fieldmom");
    // height, frequency (MHz), currents (A per V/m) for the loads 50/50, 150/150, 50/10k ohm
    let table: [(f64, f64, [f64; 3]); 14] = [
        (0.01, 30.0, [9.4323e-5, 7.1818e-5, 8.0941e-5]),
        (0.01, 100.0, [2.0921e-4, 1.1615e-4, 2.9008e-4]),
        (0.01, 230.0, [2.1279e-4, 1.1884e-4, 3.7490e-4]),
        (0.01, 350.0, [3.9580e-4, 1.3192e-4, 3.8481e-4]),
        (0.01, 500.0, [3.9242e-4, 1.3277e-4, 3.3258e-4]),
        (0.01, 800.0, [3.7575e-4, 1.3268e-4, 2.7489e-4]),
        (0.05, 10.0, [2.1814e-4, 1.1674e-4, 8.4147e-5]),
        (0.05, 30.0, [3.2278e-4, 2.8640e-4, 3.1400e-4]),
        (0.05, 60.0, [3.5502e-4, 3.7790e-4, 1.6839e-3]),
        (0.05, 100.0, [9.6010e-4, 5.5696e-4, 8.4248e-4]),
        (0.05, 150.0, [1.9227e-3, 6.5972e-4, 5.6418e-4]),
        (0.05, 230.0, [1.2943e-3, 5.9200e-4, 1.7367e-3]),
        (0.05, 350.0, [1.2104e-3, 6.1353e-4, 1.3657e-3]),
        (0.05, 500.0, [1.6648e-3, 6.2649e-4, 1.6807e-3]),
    ];
    let window = [0.85, 0.9, 0.95, 1.0, 1.05, 1.1, 1.15];
    let mut worst = [0.0f64; 2];
    for h in [0.01, 0.05] {
        let rows: Vec<_> = table.iter().filter(|r| r.0 == h).collect();
        let f: Vec<f64> = rows
            .iter()
            .flat_map(|r| window.map(|g| g * r.1 * 1e6))
            .collect();
        let fmax = f.iter().fold(0.0, |a, &b| fs_spec::fmax(a, b));
        for (k, (r1, r2)) in [(50.0, 50.0), (150.0, 150.0), (50.0, 1e4)]
            .into_iter()
            .enumerate()
        {
            let cases: Vec<_> = sixteen_waves()
                .into_iter()
                .map(|w| (line(1.0, h, 5e-4, w), r1, r2))
                .collect();
            let i = field_currents(&dir, &format!("mom{h}_{k}"), &cases, &f, fmax);
            for (row, r) in rows.iter().enumerate() {
                let at = row * window.len()..(row + 1) * window.len();
                let most = i
                    .iter()
                    .flat_map(|c| &c[0][at.clone()])
                    .fold(0.0, |a, &b| fs_spec::fmax(a, b));
                let db = 20.0 * fs_libm::log10(most / r.2[k]);
                let warned = field::rule(h, r.1 * 1e6).unwrap().is_some();
                eprintln!(
                    "h {h} m, {} MHz, loads {r1}/{r2}: {db:.1} dB, warned: {warned}",
                    r.1
                );
                let w = &mut worst[usize::from(warned)];
                *w = fs_spec::fmax(*w, db.abs());
                within(
                    "line equations / solver",
                    db.abs(),
                    0.0,
                    field::ERROR_DB[usize::from(warned)],
                );
            }
        }
    }
    eprintln!(
        "largest error: {:.1} dB without, {:.1} dB with a warning",
        worst[0], worst[1]
    );
}

/// The same network in time: a tone reaches the amplitude of `.ac`; the supply passes.
#[test]
fn field_line_in_time_and_for_dc() {
    let dir = Dir::new("fieldtran");
    let l = line(1.0, 0.05, 5e-4, (true, 30.0, 40.0));
    let f = 100e6;
    let sub = l.subckt("line", f).unwrap().0;
    let rest = "X1 e a 0 src line\nRe e 0 50\nVdc s 0 5\nRa a s 100\n";
    let ac = dir.run(
        "ac",
        &[],
        &format!("{sub}{rest}Vs src 0 AC 1\n.ac list {f:e}\n"),
    );
    let want = mag(common::complex(&ac, "v(e)")[0]);
    let p = dir.run(
        "tran",
        &[],
        &format!(
            "{sub}{rest}Vs src 0 SINE(0 10 {f:e})\n.tran 0 300n 200n 20p\n.options plotwinsize=0\n"
        ),
    );
    let v = common::real(&p, "v(e)");
    let (lo, hi) = v.iter().fold((f64::MAX, f64::MIN), |(a, b), &x| {
        (fs_spec::fmin(a, x), fs_spec::fmax(b, x))
    });
    near("tone in .tran", 0.5 * (hi - lo) / 10.0, want, 0.01);
    near("5 V through 100 + 50 ohm", 0.5 * (hi + lo), 5.0 / 3.0, 0.01);
}

const MU0: f64 = 4e-7 * PI;

/// Loops: mu0 N A cos(angle) dH/dt.
#[test]
fn magnetic_field_into_a_loop() {
    let dir = Dir::new("hloop");
    let (area, turns, angle) = (0.01, 3.0, 60.0);
    let flux = MU0 * turns * area * 0.5;
    let par = format!("loop_area={area} turns={turns} angle={angle}");
    for f in [50.0, 60.0] {
        let deck = format!(
            "X1 a 0 gen_hloop_sine level=30 t0=5m freq={f} {par}\nR1 a 0 1k\n.tran 0 0.1 0 20u\n.options plotwinsize=0\n"
        );
        let p = dir.run(&format!("sine{f}"), &["gen_hloop_sine"], &deck);
        let t: Vec<f64> = common::real(&p, "time").iter().map(|x| x.abs()).collect();
        let v = common::real(&p, "v(a)");
        let peak = v.iter().fold(0.0, |a, x| fs_spec::fmax(a, x.abs()));
        near(
            "mains field",
            peak,
            flux * 30.0 * 2.0f64.sqrt() * 2.0 * PI * f,
            1e-3,
        );
        assert!(
            t.iter()
                .zip(v)
                .filter(|x| *x.0 < 5e-3)
                .all(|x| x.1.abs() < 1e-12)
        );
    }
    // pulse: the integral of the voltage is the field
    let deck = format!(
        "X1 a 0 gen_hloop_pulse level=-300 t0=10u {par}\nR1 a 0 1k\n.tran 0 120u 0 20n\n.options plotwinsize=0\n"
    );
    let p = dir.run("pulse", &["gen_hloop_pulse"], &deck);
    let t: Vec<f64> = common::real(&p, "time").iter().map(|x| x.abs()).collect();
    let v = common::real(&p, "v(a)");
    let mut h = vec![0.0; t.len()];
    for i in 1..t.len() {
        h[i] = h[i - 1] - 0.5 * (v[i] + v[i - 1]) * (t[i] - t[i - 1]) / flux;
    }
    let shifted: Vec<f64> = t.iter().map(|t| t - 10e-6).collect();
    let peak = h.iter().fold(0.0, |a, &x| fs_spec::fmax(a, x));
    near("peak field", peak, 300.0, 3e-3);
    // front = 1.25 x (10 to 90 %), duration = 1.18 x width at half (as the surge current)
    let cross = |y: f64, from: usize| {
        let i = (from.max(1)..h.len())
            .find(|&i| (h[i - 1] - y * peak) * (h[i] - y * peak) <= 0.0 && h[i] != h[i - 1])
            .unwrap();
        (
            i,
            shifted[i - 1]
                + (y * peak - h[i - 1]) / (h[i] - h[i - 1]) * (shifted[i] - shifted[i - 1]),
        )
    };
    let top = h.iter().position(|&x| x == peak).unwrap();
    let front = 1.25 * (cross(0.9, 1).1 - cross(0.1, 1).1);
    let long = 1.18 * (cross(0.5, top).1 - cross(0.5, 1).1);
    eprintln!("field pulse: front {front:.3e} s, duration {long:.3e} s");
    near("front", front, s9::WAVE.0, 0.2);
    near("duration", long, s9::WAVE.1, 0.2);
    // no area given: an error, not a quiet zero
    let d = dir.0.join("noarea.net");
    let sub = find("gen_hloop_sine").unwrap().subckt();
    std::fs::write(
        &d,
        format!("* x\n{sub}X1 a 0 gen_hloop_sine level=1\nR1 a 0 1k\n.tran 1m\n.end\n"),
    )
    .unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", d.to_str().unwrap(), "--no-ltspice-lib"])
        .output_timeout()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stderr).to_lowercase();
    assert!(
        !out.status.success() && text.contains("loop_area"),
        "{text}"
    );
}

/// Two ways to the same number: a loop in a wave of 1 V/m has the field 1 / 377 A/m.
#[test]
fn loop_in_a_wave_agrees_with_the_radiated_estimate() {
    let (f, area) = (30e6, 1e-3);
    let small = MU0 * area * 2.0 * PI * f / 376.730_313;
    let l = fs_emi::radiate::Loop { area, around: None };
    near("loop pickup", l.pickup(f).unwrap(), small, 1e-3);
}
