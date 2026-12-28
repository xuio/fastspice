//! S-parameter models in the transient with the real engine: native networks against
//! their models, fitted from exact samples.

use std::sync::Arc;

use fs_core::{ExecTier, PlanOptions, RunStats, Sim, plan_with};
use fs_dev::api::{Decline, DeviceKind, Group, PlanCx};
use fs_dev::nport::{NPortGroup, Port, Rows, Source};
use fs_dev::smodel::ModelTran;
use fs_ir::output::Waveforms;
use fs_ir::{Circuit, InstId, InstKind, Param, SnpBlock, SnpData, SnpDc, Value};
use fs_sparam::model::{Model, Options, fit};
use fs_sparam::{C64, NPort};

type M2 = [C64; 4];

fn c(re: f64, im: f64) -> C64 {
    C64::new(re, im)
}
fn mul(a: C64, b: C64) -> C64 {
    c(a.re * b.re - a.im * b.im, a.re * b.im + a.im * b.re)
}
fn div(a: C64, b: C64) -> C64 {
    let q = b.re * b.re + b.im * b.im;
    c(
        (a.re * b.re + a.im * b.im) / q,
        (a.im * b.re - a.re * b.im) / q,
    )
}
fn add(a: C64, b: C64) -> C64 {
    c(a.re + b.re, a.im + b.im)
}
fn chain(a: M2, b: M2) -> M2 {
    let e = |i: usize, j: usize| add(mul(a[2 * i], b[j]), mul(a[2 * i + 1], b[2 + j]));
    [e(0, 0), e(0, 1), e(1, 0), e(1, 1)]
}
fn series(z: C64) -> M2 {
    [c(1.0, 0.0), z, c(0.0, 0.0), c(1.0, 0.0)]
}
fn shunt(y: C64) -> M2 {
    [c(1.0, 0.0), c(0.0, 0.0), y, c(1.0, 0.0)]
}
fn line(z: f64, td: f64, w: f64) -> M2 {
    let (co, s) = (fs_libm::cos(w * td), fs_libm::sin(w * td));
    [c(co, 0.0), c(0.0, z * s), c(0.0, s / z), c(co, 0.0)]
}
/// S for 50 ohm of a chain matrix with determinant 1.
fn to_s(m: M2) -> [C64; 4] {
    let [a, b, cc, d] = m;
    let (b, cc) = (c(b.re / 50.0, b.im / 50.0), c(cc.re * 50.0, cc.im * 50.0));
    let neg = |x: C64| c(-x.re, -x.im);
    let q = add(add(a, b), add(cc, d));
    let t = div(c(2.0, 0.0), q);
    [
        div(add(add(a, b), neg(add(cc, d))), q),
        t,
        t,
        div(add(add(neg(a), b), add(neg(cc), d)), q),
    ]
}

fn sampled(top: f64, points: usize, net: impl Fn(f64) -> M2) -> SnpData {
    let f: Vec<f64> = (0..points)
        .map(|k| top * k as f64 / (points - 1) as f64)
        .collect();
    let s = (f.iter())
        .flat_map(|f| to_s(net(std::f64::consts::TAU * f)))
        .map(|x| (x.re, x.im))
        .collect();
    SnpData {
        f,
        z0: vec![50.0; 2],
        s,
        ..SnpData::default()
    }
}

struct TestSnp;

struct Small(Model);
impl Source for Small {
    fn rows(&mut self, w: f64, rows: &mut Rows) {
        rows.from_s(&self.0.s.eval(w), &self.0.z0);
    }
}

fn model(d: &SnpData) -> Model {
    let s = d.s.iter().map(|x| c(x.0, x.1)).collect();
    let net = NPort::new(d.f.clone(), d.z0.clone(), s).unwrap();
    let o = fit(&net, &Options::default()).unwrap();
    o.model.expect("accepted")
}

impl DeviceKind for TestSnp {
    fn key(&self) -> &'static str {
        "test:snp"
    }
    fn handles(&self, ir: &Circuit, i: InstId) -> bool {
        ir.instances[i as usize].kind == InstKind::SParam
    }
    fn plan(&self, at: &[InstId], cx: &mut dyn PlanCx) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut g = NPortGroup::default();
        for &i in at {
            let m = model(&cx.circuit().snps[0].data);
            let t = cx.circuit().instances[i as usize].terminals.clone();
            let ports = t
                .chunks(2)
                .map(|t| Port {
                    p: t[0],
                    n: t[1],
                    probe: None,
                    back: None,
                })
                .collect();
            let tran = Box::new(ModelTran::new(&m, 1.0));
            g.add_transient(cx, i, ports, Box::new(Small(m)), tran, None);
        }
        Ok(Some(Box::new(g)))
    }
}

/// `deck` with the T line `T1` replaced by the model of `d`.
fn circuit(name: &str, deck: &str, d: Option<&SnpData>) -> Circuit {
    let p = std::env::temp_dir().join(format!("snp_tran_{}_{name}.cir", std::process::id()));
    std::fs::write(&p, deck).unwrap();
    let l = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
    std::fs::remove_file(&p).unwrap();
    assert!(!l.has_errors(), "{}", l.render_diagnostics());
    let mut k = l
        .circuits
        .into_iter()
        .next()
        .map(Arc::unwrap_or_clone)
        .unwrap();
    if let Some(d) = d {
        k.snps = vec![SnpBlock {
            name: "n".into(),
            file: "n.s2p".into(),
            data: Arc::new(d.clone()),
            dc: SnpDc::Data,
            active: false,
            max_error: None,
            active_given: false,
        }];
        let i = k
            .instances
            .iter_mut()
            .find(|i| i.name.eq_ignore_ascii_case("t1"))
            .unwrap();
        i.kind = InstKind::SParam;
        i.params = vec![Param {
            key: "snp".into(),
            value: Value::Num(0.0),
        }];
    }
    k
}

fn run(k: &Circuit, tier: ExecTier) -> (Waveforms, RunStats) {
    let mut reg: Vec<&'static dyn DeviceKind> = vec![&TestSnp];
    reg.extend(fs_dev::registry());
    let p = plan_with(k, &PlanOptions::default(), &reg).unwrap_or_else(|d| panic!("{d:?}"));
    let mut w = Waveforms::default();
    let s = Sim::new(&p).unwrap().run_tran(tier, &mut w).unwrap();
    (w, s)
}

fn column<'a>(w: &'a Waveforms, name: &str) -> &'a [f64] {
    let k = w
        .columns
        .iter()
        .position(|c| c.eq_ignore_ascii_case(name))
        .unwrap();
    &w.data[k]
}

/// Largest difference at the points of `a` to the straight lines through `b`.
fn differ(a: &Waveforms, b: &Waveforms, name: &str) -> f64 {
    let (x, y) = (column(a, name), column(b, name));
    let (mut j, mut e) = (1, 0.0);
    for (t, v) in a.scale.iter().zip(x) {
        while j + 1 < b.scale.len() && b.scale[j] < *t {
            j += 1;
        }
        let (t0, t1) = (b.scale[j - 1], b.scale[j]);
        let r = y[j - 1] + (y[j] - y[j - 1]) * (t - t0) / (t1 - t0);
        e = fs_spec::fmax(e, (v - r).abs());
    }
    e
}

/// 25 ohm source, 400 ohm and 0.3 pF at the far end.
fn deck(part: &str, options: &str, max: &str) -> String {
    format!(
        "* t\nV1 in 0 PULSE(0 1 0.2n 200p 200p 3n 8n)\nR1 in a 25\n{part}R2 b 0 400\n\
         C9 b 0 0.3p\n{options}\n.tran 0 20n 0 {max}\n.end\n"
    )
}
const T1: &str = "T1 a 0 b 0 Z0=50 Td=1n\n";
const LADDER: &str = "L1 a m1 2.5n Rser=0.5\nC1 m1 0 1p\nL2 m1 m2 2.5n Rser=0.5\nC2 m2 0 1p\n\
                      L3 m2 b 2.5n Rser=0.5\nC3 b 0 1p\n";
fn ladder() -> SnpData {
    sampled(20e9, 401, |w| {
        let cell = chain(series(c(0.5, w * 2.5e-9)), shunt(c(0.0, w * 1e-12)));
        chain(chain(cell, cell), cell)
    })
}
fn line75() -> SnpData {
    sampled(5e9, 401, |w| line(75.0, 1e-9, w))
}

/// The three tiers give the same bits, with trap and Gear.
#[test]
fn tiers_agree() {
    for (data, o) in [(ladder(), ""), (line75(), ".options method=gear")] {
        let k = circuit("tiers", &deck(T1, o, "1n"), Some(&data));
        let bits = |t| {
            let (w, _) = run(&k, t);
            let mut v: Vec<u64> = w.scale.iter().map(|x| x.to_bits()).collect();
            v.extend(w.data.iter().flatten().map(|x| x.to_bits()));
            v
        };
        let a = bits(ExecTier::T0);
        assert!(a == bits(ExecTier::T1) && a == bits(ExecTier::Check));
    }
}

/// The model of a network against the network: the difference is the fit error, and the step
/// control resolves the model like native parts.
#[test]
fn a_model_follows_the_network() {
    let data = ladder();
    let run = |part: &str, d: Option<&SnpData>, max: &str| {
        run(&circuit("follow", &deck(part, "", max), d), ExecTier::T1)
    };
    let native = run(LADDER, None, "1p");
    let fine = run(T1, Some(&data), "1p");
    let free = run(T1, Some(&data), "1n");
    let (fit, step) = (
        differ(&fine.0, &native.0, "v(b)"),
        differ(&free.0, &fine.0, "v(b)"),
    );
    println!(
        "fit {fit:.2e}, step control {step:.2e} with {} points",
        free.1.points
    );
    assert!(fit < 1e-2 && step < 6e-2 && free.1.points < 1000);
}

/// A pulse that runs up and down inside a long network keeps its time at default steps: 30
/// passes of a line of 1 ns between open ends, seen through a file, against a run with fine steps.
/// Exact rule 1.1 % of the largest voltage with 1550 points; with the coarser model before the fit
/// went down to the noise 2.8 % with 718, trap 8.5 % with 734. Against the exact line the
/// error fell from 3.2 % to 2.2 %: the closer model keeps the edges, and they take the points.
#[test]
fn echoes_keep_their_time() {
    let deck = |max: &str| {
        format!(
            "* t\nI1 0 a PULSE(0 20m 1n 0.4n 0.4n 0.4n 1)\nR1 a 0 2k\n{T1}R2 b 0 2k\n\
             .tran 0 31n 0 {max}\n.end\n"
        )
    };
    let data = line75();
    let run = |max: &str| run(&circuit("echo", &deck(max), Some(&data)), ExecTier::T1);
    let (fine, free) = (run("2p"), run("1n"));
    let e = differ(&free.0, &fine.0, "v(b)");
    let top = column(&fine.0, "v(b)")
        .iter()
        .fold(0.0, |m, v| fs_spec::fmax(m, v.abs()));
    println!("{e:.2e} of {top:.3} V, {} points", free.1.points);
    assert!(top > 0.5 && e < 0.02 * top && free.1.points < 1700);
}

/// Largest `|v|` in a window.
fn largest(w: &Waveforms, name: &str, from: f64, to: f64) -> f64 {
    let v = w.scale.iter().zip(column(w, name));
    v.filter(|(t, _)| **t >= from && **t < to)
        .fold(0.0, |m, (_, v)| fs_spec::fmax(m, v.abs()))
}

/// No loss from the steps: a capacitor (or a coil) from a file rings with an ordinary partner
/// (32 MHz, Q = 100) as long as the ordinary part does.
#[test]
fn a_tank_keeps_its_q() {
    let part = |y: &dyn Fn(f64) -> C64| sampled(1e9, 401, |w| shunt(y(w)));
    // 1 nF with 50 mohm; 25 nH with 50 mohm
    let cap = part(&|w| div(c(0.0, w * 1e-9), c(1.0, w * 1e-9 * 0.05)));
    let coil = part(&|w| div(c(1.0, 0.0), c(0.05, w * 25e-9)));
    let (c0, l0) = ("C1 b 0 1n Rser=50m\n", "L1 b 0 25n Rser=50m\n");
    for (data, native, partner) in [
        (&cap, c0, "L2 b 0 25n Rser=0\n"),
        (&coil, l0, "C2 b 0 1n\n"),
    ] {
        for max in ["1n", "0.3n"] {
            let late = |part: &str, d: Option<&SnpData>| {
                let deck = format!(
                    "* t\nI1 0 b PWL(0 0 1n 0 2n 0.1 3n 0)\nR1 a 0 1Meg\nR3 b 0 1Meg\n{part}{partner}\
                     .tran 0 1.6u 0 {max}\n.end\n"
                );
                let (w, _) = run(&circuit("tank", &deck, d), ExecTier::T1);
                largest(&w, "v(b)", 1.5e-6, 1.6e-6) / largest(&w, "v(b)", 1e-8, 5e-8)
            };
            let (own, model) = (late(native, None), late(T1, Some(data)));
            println!("{max}: decay {own:.4}, from the file {model:.4}");
            assert!((model / own - 1.0).abs() < 0.03);
        }
    }
}

/// A supply network (die 10 nF, capacitor 200 nF on 0.35 nH) rings for some periods of 11 ns
/// after a load step of 1 A, with a capacitor of 1 uF at the other port. At default steps the file
/// follows it as well as the ordinary parts do (6 mV; 47 mV without the error test per mode).
#[test]
fn a_supply_rings_in_time() {
    let cap = |w: f64, cap: f64, l: f64, r: f64| {
        let z = c(r, w * l);
        div(c(0.0, w * cap), add(c(1.0, 0.0), mul(c(0.0, w * cap), z)))
    };
    let data = sampled(1e9, 1001, |w| {
        let plane = series(c(0.5e-3, w * 50e-12));
        let (die, big) = (cap(w, 10e-9, 0.0, 5e-3), cap(w, 200e-9, 0.3e-9, 15e-3));
        chain(chain(shunt(die), plane), shunt(big))
    });
    let parts =
        "R3 a n1 5m\nC1 n1 0 10n\nL1 a b 50p Rser=0.5m\nC2 b n2 200n\nL2 n2 0 0.3n Rser=15m\n";
    let deck = |part: &str, max: &str| {
        format!(
            "* t\nI1 0 a PWL(0 0 10n 0 11n 1)\nR1 a 0 1k\nC3 b m 1u\nR2 m 0 5m\n{part}.tran 0 500n 0 {max}\n.end\n"
        )
    };
    let run = |part: &str, d: Option<&SnpData>, max: &str| {
        run(&circuit("supply", &deck(part, max), d), ExecTier::T1)
    };
    let fine = run(parts, None, "20p");
    let (own, model) = (run(parts, None, "5n"), run(T1, Some(&data), "5n"));
    let (a, b) = (
        differ(&own.0, &fine.0, "v(a)"),
        differ(&model.0, &fine.0, "v(a)"),
    );
    let (n, m) = (own.1.points, model.1.points);
    println!("parts {a:.2e} V, {n} points; from the file {b:.2e} V, {m} points");
    assert!(b < a && 2 * m < 3 * n);
}

/// An ideal switch cuts 6 A off a supply network. The port and the open switch are a loop
/// much faster than the steps; its voltage must not flip from point to point afterwards. The 0 V
/// source keeps the smoothing of the output away.
#[test]
fn a_cut_current_leaves_no_ringing() {
    // 12 V, 20 nH + 0.1 ohm, 1 nF with 0.3 nH + 10 mohm
    let data = sampled(1e9, 401, |w| {
        let y = div(
            c(0.0, w * 1e-9),
            c(1.0 - w * w * 0.3e-9 * 1e-9, w * 1e-9 * 0.01),
        );
        chain(series(c(0.1, w * 20e-9)), shunt(y))
    });
    let parts = "L1 a b 20n Rser=0.1\nC1 b n1 1n\nR3 n1 n2 10m\nL2 n2 0 0.3n Rser=0\n";
    for o in ["", ".options method=gear"] {
        let late = |part: &str, d: Option<&SnpData>| {
            let deck = format!(
                "* t\nV1 a 0 12\n{part}V9 b m 0\nR9 m 0 1G\nS1 b x g 0 SW\nR2 x 0 2\n\
                 V2 g 0 PULSE(1 0 20n 1n 1n 1u 2u)\n.model SW SW(Ron=10m Roff=1Meg Vt=0.5)\n{o}\n\
                 .tran 0 30n 0 1n\n.end\n"
            );
            let (w, _) = run(&circuit("cut", &deck, d), ExecTier::T1);
            // 20 ps to 1 ns after the cut
            largest(&w, "v(m)", 20.52e-9, 21.5e-9)
        };
        let (own, model) = (late(parts, None), late(T1, Some(&data)));
        println!("{o}: largest {own:.2} V, from the file {model:.2} V");
        assert!((model - own).abs() < 3.0);
    }
}

/// Largest `|average of v over the last d seconds|` at the points of a window.
fn largest_average(w: &Waveforms, name: &str, d: f64, from: f64, to: f64) -> f64 {
    let (t, v) = (&w.scale, column(w, name));
    let mut area = vec![0.0; t.len()];
    for k in 1..t.len() {
        area[k] = area[k - 1] + 0.5 * (v[k] + v[k - 1]) * (t[k] - t[k - 1]);
    }
    let (mut j, mut m) = (0, 0.0);
    for k in 1..t.len() {
        let q = t[k] - d;
        while j + 1 < k && t[j + 1] <= q {
            j += 1;
        }
        if q > t[j] && t[k] >= from && t[k] < to {
            let x = v[j] + (v[j + 1] - v[j]) * (q - t[j]) / (t[j + 1] - t[j]);
            let a = area[k] - area[j] - 0.5 * (v[j] + x) * (q - t[j]);
            m = fs_spec::fmax(m, (a / d).abs());
        }
    }
    m
}

/// No energy from the model: with switched reactive loads and almost no loss the file may not give
/// more than the exact line, neither at first nor after 180 openings of the switch.
///
/// Averages over 100 ps, half a period at the end of the file (5 GHz). Each opening cuts up to 50 mA
/// at a node without a capacitance: that peak depends on what the model does far above the file. It was
/// 1.3 V with one fit and is 61 V, about 1 ps long, with a closer one (exact line 2.8 V; 2.9 V
/// with 0.02 pF at the node).
#[test]
fn switched_loads_do_not_grow() {
    let data = line75();
    for o in ["", ".options method=gear"] {
        let deck = format!(
            "* t\nI1 0 a PULSE(0 20m 0.1n 50p 50p 0.5n 1)\nR1 a 0 100k\n{T1}R2 b 0 100k\n\
             L1 b 0 3n\nS1 b x c 0 SW\nC1 x 0 1p\nR3 x 0 100k\nV2 c 0 PULSE(0 1 1n 10p 10p 0.37n 0.81n)\n\
             .model SW SW(Ron=1m Roff=1Meg Vt=0.5)\n{o}\n.tran 0 200n 0 50p\n.end\n"
        );
        let of = |d: Option<&SnpData>| {
            let (w, s) = run(&circuit("switched", &deck, d), ExecTier::T1);
            let top = |from: f64, to: f64| largest_average(&w, "v(b)", 100e-12, from, to);
            (top(0.0, 20e-9), top(150e-9, 201e-9), s.points)
        };
        let (line, file) = (of(None), of(Some(&data)));
        println!(
            "{o}: first and last average, points: line {line:.3?} V, from the file {file:.3?} V"
        );
        assert!(line.0 > 0.5 && file.0 < 1.5 * line.0);
        assert!(line.1 < line.0 && file.1 < 1.5 * line.1);
    }
}
