//! IBIS `[Composite Current]` with the die capacitance at the supply: a driver made
//! of two switched conductors and two capacitors, whose file is computed here, against that file
//! and closed forms.

mod common;
use common::{Run, tmp_tag, try_run_text};
use fs_out::plot::Plot;
use std::fmt::Write as _;

const VCC: f64 = 3.3;
const C: f64 = 5e-12;
/// Current of the pre-driver.
const PRE: f64 = 2e-3;
/// Rows of a waveform, 10 ps apart.
const ROWS: usize = 301;

struct Driver {
    ecl: bool,
    /// Conductance of the pull-up and of the pull-down.
    g: [f64; 2],
    /// Part of the die capacitance at the supply.
    up: f64,
}

const ECL: Driver = Driver {
    ecl: true,
    g: [0.1, 0.0035],
    up: C,
};
const CMOS: Driver = Driver {
    ecl: false,
    g: [0.04, 0.05],
    up: 3e-12,
};

/// Voltage of the pad and current from the supply, one pair per row.
type Rows = Vec<(f64, f64)>;

impl Driver {
    /// The voltage behind the resistor of the fixture.
    fn fixture(&self) -> f64 {
        if self.ecl { VCC - 2.0 } else { 0.0 }
    }

    /// Runge-Kutta, 20 steps per row, of `C dv/dt = -(currents out of the pad)`.
    fn wave(&self, rise: bool, r: f64) -> Rows {
        let low = if self.ecl { VCC } else { 0.0 };
        let k = |t: f64| {
            let x = ((t - 0.3e-9) / 1e-9).clamp(0.0, 1.0);
            let s = x * x * x * (10.0 - 15.0 * x + 6.0 * x * x);
            if rise { s } else { 1.0 - s }
        };
        let f = |t: f64, v: f64| {
            let up = k(t) * self.g[0] * (v - VCC);
            let down = (1.0 - k(t)) * self.g[1] * (v - low);
            (-(up + down + (v - self.fixture()) / r) / C, up, down)
        };
        let g = [k(0.0) * self.g[0], (1.0 - k(0.0)) * self.g[1], 1.0 / r];
        let mut v = (g[0] * VCC + g[1] * low + g[2] * self.fixture()) / (g[0] + g[1] + g[2]);
        let h = 10e-12 / 20.0;
        let mut out = vec![];
        for j in 0..ROWS {
            let t = j as f64 * 10e-12;
            let (dv, up, down) = f(t, v);
            let at_supply = if self.ecl { up + down } else { up };
            out.push((v, PRE - at_supply - self.up * dv));
            for n in 0..20 {
                let t = t + f64::from(n) * h;
                let a = f(t, v).0;
                let b = f(t + h / 2.0, v + h / 2.0 * a).0;
                let c = f(t + h / 2.0, v + h / 2.0 * b).0;
                let d = f(t + h, v + h * c).0;
                v += h / 6.0 * (a + 2.0 * b + 2.0 * c + d);
            }
        }
        out
    }

    fn file(&self) -> String {
        let three = |v: f64| format!("{v:.8e} {v:.8e} {v:.8e}");
        let mut s = format!(
            "[IBIS Ver] 5.0\n[File Name] cc.ibs\n[File Rev] 1\n[Component] CC\n[Manufacturer] own\n\
             [Package]\nR_pkg 0 0 0\nL_pkg 0 0 0\nC_pkg 0 0 0\n[Pin] signal_name model_name\n1 D M\n\
             [Model] M\nModel_type {}\nPolarity Non-Inverting\nC_comp 5pF 5pF 5pF\n\
             [Voltage Range] 3.3 3.3 3.3\n",
            if self.ecl { "Output_ECL" } else { "Output" }
        );
        for (name, g) in [
            ("Pulldown", if self.ecl { -self.g[1] } else { self.g[1] }),
            ("Pullup", -self.g[0]),
        ] {
            let _ = writeln!(s, "[{name}]");
            for x in [-VCC, 0.0, VCC, 2.0 * VCC] {
                let _ = writeln!(s, "{x} {}", three(g * x));
            }
        }
        s += "[Ramp]\ndV/dt_r 0.5/0.5n 0.5/0.5n 0.5/0.5n\ndV/dt_f 0.5/0.5n 0.5/0.5n 0.5/0.5n\n\
              R_load = 50\n";
        for (name, rise) in [("Rising", true), ("Falling", false)] {
            for r in [50.0, 100.0] {
                let rows = self.wave(rise, r);
                let _ = writeln!(
                    s,
                    "[{name} Waveform]\nR_fixture = {r}\nV_fixture = {}",
                    self.fixture()
                );
                for (j, (v, _)) in rows.iter().enumerate() {
                    let _ = writeln!(s, "{}p {}", 10 * j, three(*v));
                }
                s += "[Composite Current]\n";
                for (j, (_, i)) in rows.iter().enumerate() {
                    let _ = writeln!(s, "{}p {}", 10 * j, three(*i));
                }
            }
        }
        s + "[End]\n"
    }

    fn run(&self, body: &str) -> Run {
        let file = std::env::temp_dir().join(format!("fs-ibiscc-{}.ibs", tmp_tag()));
        std::fs::write(&file, self.file()).unwrap();
        let deck = format!(
            "* composite\n.ibis U file=\"{}\"\n{body}\n.options plotwinsize=0 numdgt=15\n.end\n",
            file.display()
        );
        let go = |more: &[&str]| try_run_text("ibiscc", &deck, more);
        let r = go(&["--mode", "check"]).and_then(|_| go(&["--raw-double"]));
        std::fs::remove_file(&file).ok();
        r.unwrap_or_else(|e| panic!("{e}\n{body}"))
    }
}

fn at(p: &Plot, col: &str, t: f64) -> f64 {
    common::interp(common::real(p, "time"), common::real(p, col), t)
}

/// On the fixtures of its file the driver takes from the supply what the file says, in the middle
/// of the edges too: there the die capacitance matters most (ECL: 1.8 instead of 19.4 mA).
#[test]
fn supply_current_of_the_files_own_fixture() {
    for d in [ECL, CMOS] {
        for r in [50.0, 100.0] {
            let p = d.run(&format!(
                "Vs vcc 0 3.3\nVt vt 0 {}\nVb in 0 PULSE(0 1 1n 1p 1p 5n 20n)\n\
                 X1 pad in NC NC vcc 0 U pin=1\nRl pad vt {r}\n.tran 0 10n 0 2p",
                d.fixture()
            ));
            let p = &p.plots[0];
            for (rise, start) in [(true, 1e-9), (false, 6.001e-9)] {
                let rows = d.wave(rise, r);
                let size = rows
                    .iter()
                    .fold(0.0, |m: f64, x| fs_spec::fmax(m, x.1.abs()));
                for (j, (v, i)) in rows.iter().enumerate().skip(1).step_by(3) {
                    let t = start + 0.5e-12 + j as f64 * 10e-12;
                    let (gv, gi) = (at(p, "v(pad)", t), -at(p, "i(vs)", t));
                    assert!(
                        (gv - v).abs() < 0.03,
                        "ecl {} {r} {rise} {j}: {gv} {v}",
                        d.ecl
                    );
                    assert!(
                        (gi - i).abs() < 0.04 * size,
                        "ecl {} {r} {rise} {j}: {gi} {i}",
                        d.ecl
                    );
                }
            }
        }
    }
}

/// 1 V on the supply reaches the pad through `C_up`: `jw C_up/(g + 1/50 + jw C)`; what flows from
/// the supply is `jw C_up (1 - V(pad))`, and the pins of the part add up to 0.
#[test]
fn the_supply_reaches_the_pad() {
    let w = 2.0 * std::f64::consts::PI * 1e9;
    for (d, g) in [(CMOS, 0.05), (ECL, 0.0)] {
        // the low ECL output is a conductor to the supply
        let direct = if d.ecl { d.g[1] } else { 0.0 };
        let r = d.run(
            "Vs vcc 0 3.3 AC 1\nVb in 0 0\nX1 pad in NC NC vcc 0 U pin=1\nRl pad 0 50\n.ac list 1g",
        );
        let p = &r.plots[0];
        let get = |n: &str| common::complex(p, n)[0];
        let (nr, ni) = (direct, w * d.up);
        let (dr, di) = (direct + g + 0.02, w * C);
        let m = dr * dr + di * di;
        let want = ((nr * dr + ni * di) / m, (ni * dr - nr * di) / m);
        let v = get("v(pad)");
        let e = fs_libm::hypot(v.0 - want.0, v.1 - want.1);
        assert!(e < 0.01, "ecl {}: {v:?} for {want:?}", d.ecl);
        // (direct + jw C_up) (1 - V)
        let i = (
            nr * (1.0 - want.0) + ni * want.1,
            ni * (1.0 - want.0) - nr * want.1,
        );
        let s = get("i(vs)");
        let e = fs_libm::hypot(s.0 + i.0, s.1 + i.1);
        assert!(
            e < 0.01 * fs_libm::hypot(i.0, i.1),
            "ecl {}: {s:?} for {i:?}",
            d.ecl
        );
        let all = ["i1(x1)", "i5(x1)", "i6(x1)"].map(get);
        let sum = all.iter().fold((0.0, 0.0), |s, i| (s.0 + i.0, s.1 + i.1));
        assert!(fs_libm::hypot(sum.0, sum.1) < 1e-12, "{all:?}");
    }
}

/// Capacitors and conductors are reciprocal: the same transfer impedance both ways, in `.ac` and,
/// with a supply behind 1 nH, a pad that follows the supply in `.tran`.
#[test]
fn both_ways_the_same() {
    let part = "X1 pad in NC NC vcc 0 U pin=1\nVb in 0 0\nVq q 0 3.3\nRs q vcc 2\nRl pad 0 50\n";
    let z = |src: &str, out: &str| {
        let r = CMOS.run(&format!("{part}I1 0 {src} AC 1\n.ac list 100meg 1g 5g"));
        common::complex(&r.plots[0], out)
    };
    for (a, b) in z("vcc", "v(pad)").iter().zip(z("pad", "v(vcc)")) {
        let size = fs_libm::hypot(b.0, b.1);
        assert!(
            size > 1e-3 && fs_libm::hypot(a.0 - b.0, a.1 - b.1) < 1e-9 * size,
            "{a:?} {b:?}"
        );
    }
    // a step of 0.1 V within 20 ps at the supply: C_up/C of it at a pad with a light load
    let r = CMOS.run(
        "Vs vcc 0 PWL(0 3.3 1n 3.3 1.02n 3.4)\nVb in 0 0\nX1 pad in NC NC vcc 0 U pin=1\n\
         Rl pad 0 50\n.tran 0 2n 0 1p",
    );
    let v = common::real(&r.plots[0], "v(pad)");
    let top = v.iter().fold(0.0, |m: f64, v| fs_spec::fmax(m, *v));
    // R = 1/(0.05 + 0.02), a ramp of 5 V/ns: C_up R 5e9 (1 - exp(-20 ps/(R C)))
    let r = 1.0 / 0.07;
    let want = 3e-12 * r * 5e9 * (1.0 - fs_libm::exp(-20e-12 / (r * C)));
    assert!((top - want).abs() < 0.03 * want, "{top} for {want}");
}
