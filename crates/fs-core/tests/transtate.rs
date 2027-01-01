//! The saved state of `.tran`. A run that keeps a state on its way and one that goes on
//! from it take the same path, so their equal bits say nothing about a memory that both of them
//! lose. Every device kind therefore has a deck here whose memory matters at the save point:
//! compared with a run without a save point, and once with the memory of another time, which that
//! comparison must notice.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan};
use fs_ir::output::Waveforms;
use fs_ir::transtate::{TranSave, TranState};
use fs_ir::{Analysis, Circuit};
use fs_spec::{fmax, fmin};

/// A circuit and the folder of its files (Verilog-A is read when the run is planned).
struct Deck(Circuit, PathBuf);

impl std::ops::Deref for Deck {
    type Target = Circuit;
    fn deref(&self) -> &Circuit {
        &self.0
    }
}

impl Drop for Deck {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.1).ok();
    }
}

fn folder() -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // (wasm has neither a temporary folder nor process ids)
    let (tmp, id) = if cfg!(target_family = "wasm") {
        ("/tmp".into(), 0)
    } else {
        (std::env::temp_dir(), std::process::id())
    };
    let d = tmp.join(format!("fs_trst_{id}_{n}"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn circuit(body: &str) -> Deck {
    let d = folder();
    if body.contains("m.va") {
        std::fs::write(d.join("m.va"), VA).unwrap();
    }
    if body.contains("m.ibs") {
        let (t, o) = (
            fs_ibis::selfmade::Toy::cmos(),
            fs_ibis::selfmade::Contents::default(),
        );
        std::fs::write(d.join("m.ibs"), fs_ibis::selfmade::file("M", &t, &o)).unwrap();
    }
    if body.contains("m.s2p") {
        std::fs::write(d.join("m.s2p"), low_pass()).unwrap();
    }
    let f = d.join("t.net");
    std::fs::write(&f, format!("* t\n{body}\n.end\n")).unwrap();
    let l = fs_front::load(&f, &fs_front::FrontOptions::default()).expect("deck loads");
    assert!(!l.has_errors(), "{body}\n{}", l.render_diagnostics());
    Deck(
        Arc::unwrap_or_clone(l.circuits.into_iter().next().unwrap()),
        d,
    )
}

type Run = (Waveforms, RunStats, Option<Arc<TranState>>);

fn try_run(c: &Circuit, tier: ExecTier) -> Result<Run, SimError> {
    let p = plan(c, &PlanOptions::default()).unwrap_or_else(|d| panic!("{d:?}"));
    let mut s = Sim::new(&p).unwrap();
    let mut w = Waveforms::default();
    let st = s.run_tran(tier, &mut w)?;
    Ok((w, st, s.take_state()))
}

fn run(c: &Circuit, tier: ExecTier) -> Run {
    try_run(c, tier).unwrap_or_else(|e| panic!("{e}"))
}

/// The run keeps its state at `at`.
fn saving(c: &Circuit, at: f64) -> Circuit {
    Circuit {
        tran_save: Some(TranSave {
            at: Some(at),
            ..TranSave::default()
        }),
        ..c.clone()
    }
}

/// The run goes on from `st` up to the end of `c`'s own run.
fn from(c: &Circuit, st: Arc<TranState>) -> Circuit {
    let mut c = c.clone();
    for a in &mut c.analyses {
        if let Analysis::Tran { tstop, .. } = a {
            *tstop -= st.time;
        }
    }
    c.tran_start = Some(st);
    c
}

fn tstop_of(c: &Circuit) -> f64 {
    let t = c.analyses.iter().find_map(|a| match a {
        Analysis::Tran { tstop, .. } => Some(*tstop),
        _ => None,
    });
    t.unwrap()
}

fn column<'a>(w: &'a Waveforms, name: &str) -> &'a [f64] {
    let k = (w.columns.iter()).position(|c| c.eq_ignore_ascii_case(name));
    &w.data[k.unwrap_or_else(|| panic!("no {name} in {:?}", w.columns))]
}

fn at(w: &Waveforms, y: &[f64], t: f64) -> f64 {
    let k = w.scale.partition_point(|&s| s < t).clamp(1, y.len() - 1);
    let (a, b) = (w.scale[k - 1], w.scale[k]);
    y[k - 1] + (y[k] - y[k - 1]) * fmin((t - a) / (b - a), 1.0)
}

/// Mean distance of two runs in a column from `t0` to the end of the run, as a part of the range
/// of `a` over the whole run.
fn distance(a: &Waveforms, b: &Waveforms, name: &str, t0: f64) -> f64 {
    let (ya, yb) = (column(a, name), column(b, name));
    let (lo, hi) = (ya.iter()).fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), &v| {
        (fmin(l, v), fmax(h, v))
    });
    let t1 = a.scale[a.scale.len() - 1];
    let n = 400;
    let sum: f64 = (0..n)
        .map(|k| t0 + (t1 - t0) * (f64::from(k) + 0.5) / f64::from(n))
        .map(|t| (at(a, ya, t) - at(b, yb, t)).abs())
        .sum();
    sum / f64::from(n) / (hi - lo)
}

struct Kind {
    /// The part whose memory is tested, and the column that shows it.
    part: &'static str,
    see: &'static str,
    deck: &'static str,
    /// Time of the state, and of the wrong memory (0: the kind keeps nothing outside the solution).
    at: f64,
    wrong: f64,
    /// Largest distance from the run without a save point.
    tol: f64,
}

const fn kind(
    part: &'static str,
    see: &'static str,
    at: f64,
    wrong: f64,
    tol: f64,
    deck: &'static str,
) -> Kind {
    Kind {
        part,
        see,
        deck,
        at,
        wrong,
        tol,
    }
}

const VA: &str = "`include \"disciplines.vams\"\nmodule st(i, p, n);\n  inout i, p, n; \
    electrical i, p, n;\n  integer s;\n  analog begin\n    \
    if (V(i,n) > 0.7) s = 1; else if (V(i,n) < 0.3) s = 0;\n    V(p,n) <+ s;\n  end\nendmodule\n";

/// A low pass of 25 ohm, 1 nF, 25 ohm between two 50 ohm ports.
fn low_pass() -> String {
    let mut s = String::from("# Hz S RI R 50\n");
    for k in 0..400 {
        let f = 1e6 * f64::from(k);
        // Z11 = Z22 = 25 + z, Z12 = z, z = 1 / (jwC) as admittance y = jwC:
        // S from the even and odd halves: odd = 25 ohm, even = 25 + 2 z
        let y = std::f64::consts::TAU * f * 1e-9;
        let odd = (25.0 - 50.0) / 75.0;
        // even: (25 + 2/(jy) - 50) / (25 + 2/(jy) + 50) = (2 - 25 jy) / (2 + 75 jy)
        let d = 4.0 + 5625.0 * y * y;
        let even = ((4.0 - 1875.0 * y * y) / d, (-200.0 * y) / d);
        let (r, t) = ((even.0 + odd) / 2.0, (even.0 - odd) / 2.0);
        let i = even.1 / 2.0;
        s += &format!("{f:e} {r:e} {i:e} {t:e} {i:e} {t:e} {i:e} {r:e} {i:e}\n");
    }
    s
}

const KINDS: &[Kind] = &[
    // ---- the solution holds the memory
    kind(
        "C1",
        "V(b)",
        1.3e-3,
        0.0,
        2e-4,
        "V1 a 0 SIN(0 1 1k)\nR1 a b 1k\nC1 b 0 1u\n\
        E1 e 0 b 0 2\nG1 0 e b 0 1m\nF1 0 e V1 1\nH1 h 0 V1 1\nR2 e 0 1k\nR3 h 0 1k\nI1 0 b 1m\n\
        .tran 0 3m 0 2u",
    ),
    kind(
        "L1",
        "V(c)",
        1.3e-3,
        0.0,
        2e-4,
        "V1 a 0 PULSE(0 1 0.1m 1u 1u 1 2)\nR1 a b 10\n\
        L1 b 0 10m\nL2 c 0 40m\nK1 L1 L2 0.9\nR2 c 0 100\n.tran 0 3m 0 2u",
    ),
    kind(
        "E1",
        "V(b)",
        1.3e-3,
        0.0,
        1e-3,
        "V1 a 0 PULSE(0 1 0.1m 1u 1u 1 2)\nR1 a 0 1k\n\
        E1 b 0 a 0 laplace=1/(1+s*0.2m+(s*0.4m)**2)\nR2 b 0 1k\n.tran 0 3m 0 2u",
    ),
    // a delay: the edge at 1 ms is on its way at the save point; then a hold with a filter
    kind(
        "E1",
        "V(b)",
        1.3e-3,
        0.5e-3,
        2e-4,
        "V1 a 0 PULSE(0 1 0.2m 1u 1u 0.8m 10)\nR1 a 0 1k\n\
        E1 b 0 a 0 laplace=exp(-s*0.7m)*(1+s*1u)/(1+s*0.1m)\nR2 b 0 1k\n.tran 0 3m 0 2u",
    ),
    kind(
        "G1",
        "V(b)",
        1.3e-3,
        0.5e-3,
        2e-4,
        "V1 a 0 PULSE(0 1 0.2m 1u 1u 0.8m 10)\nR1 a 0 1k\n\
        G1 0 b a 0 laplace=(1-exp(-s*0.9m))/(s*0.9m)/(1+s*0.1m)\nR2 b 0 1\n.tran 0 3m 0 2u",
    ),
    // ---- charges, limited voltages
    kind(
        "D1",
        "V(b)",
        5e-6,
        1e-7,
        2e-3,
        "V1 a 0 PULSE(-2 5 0 10n 10n 5.05u 20u)\nR1 a b 1k\n\
        D1 b 0 DX\n.model DX D(IS=1e-14 TT=2u CJO=50p)\n.tran 0 10u 0 5n",
    ),
    kind(
        "D1",
        "V(b)",
        1.4e-3,
        0.0,
        1e-3,
        "V1 a 0 SIN(0 5 1k)\nR1 a b 1k\nD1 b 0 DX\n\
        C1 b 0 10n\n.model DX D(Ron=1 Roff=1Meg Vfwd=0.6)\n.tran 0 3m 0 2u",
    ),
    kind(
        "Q1",
        "V(c)",
        5e-6,
        1e-7,
        2e-3,
        "V1 a 0 PULSE(-1 5 0 10n 10n 5.05u 20u)\nVC p 0 5\n\
        RB a b 10k\nRC p c 1k\nQ1 c b 0 QX\n.model QX NPN(IS=1e-15 BF=100 TF=1n TR=1u CJE=5p CJC=3p)\n\
        .tran 0 10u 0 5n",
    ),
    kind(
        "J1",
        "V(d)",
        5e-6,
        4e-6,
        2e-3,
        "V1 a 0 PULSE(-3 0 0 10n 10n 4.5u 9u)\nVD p 0 5\n\
        RG a g 100k\nRD p d 1k\nJ1 d g 0 JX\n.model JX NJF(VTO=-2 BETA=1m CGS=10p CGD=5p)\n\
        .tran 0 10u 0 5n",
    ),
    // in the tail of the turn-off; the wrong memory is that of the conducting device
    kind(
        "Z1",
        "V(c)",
        5.4e-6,
        3e-6,
        2e-3,
        "V1 a 0 PULSE(0 15 0 50n 50n 4.9u 20u)\nVD p 0 100\n\
        RG a g 25\nRL p c 10\nZ1 c g 0 ZX\n.model ZX NIGBT(TAU=1u)\n\
        .tran 0 10u 0 5n",
    ),
    kind(
        "M1",
        "V(d)",
        5e-6,
        4e-6,
        2e-3,
        "V1 a 0 PULSE(0 5 0 10n 10n 4.5u 9u)\nVD p 0 5\n\
        RG a g 100k\nRD p d 1k\nM1 d g 0 0 NX W=1000u L=10u\n\
        .model NX NMOS(VTO=1 KP=100u TOX=50n)\n.tran 0 10u 0 5n",
    ),
    kind(
        "M1",
        "V(d)",
        5e-6,
        4e-6,
        2e-3,
        "V1 a 0 PULSE(0 5 0 10n 10n 4.5u 9u)\nVD p 0 5\n\
        RG a g 100k\nRD p d 1k\nM1 d g 0 0 NX W=1000u L=10u\n\
        .model NX NMOS(LEVEL=2 VTO=1 KP=100u TOX=50n)\n.tran 0 10u 0 5n",
    ),
    kind(
        "M1",
        "V(d)",
        5e-6,
        4e-6,
        2e-3,
        "V1 a 0 PULSE(0 5 0 10n 10n 4.5u 9u)\nVD p 0 5\n\
        RG a g 100k\nRD p d 1k\nM1 d g 0 0 NX W=1000u L=10u\n\
        .model NX NMOS(LEVEL=3 VTO=1 KP=100u TOX=50n)\n.tran 0 10u 0 5n",
    ),
    kind(
        "M1",
        "V(d)",
        5e-6,
        4e-6,
        2e-3,
        "V1 a 0 PULSE(0 3 0 10n 10n 4.5u 9u)\nVD p 0 3\n\
        RG a g 10k\nRD p d 1k\nM1 d g 0 0 NX W=1000u L=10u\n\
        .model NX NMOS(LEVEL=8 CGSO=1u CGDO=1u)\n.tran 0 10u 0 5n",
    ),
    kind(
        "M1",
        "V(d)",
        5e-6,
        4e-6,
        2e-3,
        "V1 a 0 PULSE(0 1.5 0 10n 10n 4.5u 9u)\nVD p 0 1.5\n\
        RG a g 10k\nRD p d 1k\nM1 d g 0 0 NX W=100u L=1u\n\
        .model NX NMOS(LEVEL=14 CGSO=1u CGDO=1u)\n.tran 0 10u 0 5n",
    ),
    kind(
        "M1",
        "V(d)",
        5e-6,
        4e-6,
        2e-3,
        "V1 a 0 PULSE(0 10 0 10n 10n 4.5u 9u)\nVD p 0 10\n\
        RG a g 1k\nRD p d 10\nM1 d g 0 0 VX\n\
        .model VX VDMOS(VTO=3 KP=20 CGS=500p CGDMAX=300p CGDMIN=50p)\n.tran 0 10u 0 5n",
    ),
    // the same with its own temperature: the wrapped kind keeps its charges too
    kind(
        "M1",
        "V(d)",
        5e-6,
        4e-6,
        2e-3,
        "V1 a 0 PULSE(0 10 0 10n 10n 4.5u 9u)\nVD p 0 10\n\
        RG a g 1k\nRD p d 10\nM1 d g 0 0 VX\n.heat M1 foster=2,3u\n\
        .model VX VDMOS(VTO=3 KP=20 CGS=500p CGDMAX=300p CGDMIN=50p trd1=6m)\n.tran 0 10u 0 5n",
    ),
    kind(
        "C1",
        "V(b)",
        1.3e-3,
        0.3e-3,
        1e-3,
        "V1 a 0 SIN(0 1 1k)\nR1 a b 1k\nC1 b 0 Q=1u*x+0.3u*x**3\n\
        .tran 0 3m 0 2u",
    ),
    kind(
        "L1",
        "V(b)",
        1.3e-3,
        0.3e-3,
        1e-3,
        "V1 a 0 SIN(0 1 1k)\nR1 a b 10\nL1 b 0 Flux=1m*tanh(10*x)\n\
        .tran 0 3m 0 2u",
    ),
    kind(
        "C1",
        "V(b)",
        1.3e-3,
        0.3e-3,
        1e-3,
        "V1 a 0 SIN(0 1 1k)\nR1 a b 1k\nC1 b 0 1u Rser=500\n\
        .tran 0 3m 0 2u",
    ),
    // ---- switches: the control is inside the hysteresis band at the save point
    kind(
        "S1",
        "V(o)",
        1.25e-3,
        0.2e-3,
        2e-3,
        "V1 a 0 PWL(0 0 1m 1 2m 0)\nVP p 0 1\nR1 p o 1k\n\
        S1 o 0 a 0 SX\n.model SX SW(Ron=1 Roff=1Meg Vt=0.5 Vh=0.3)\n.tran 0 2m 0 2u",
    ),
    kind(
        "W1",
        "V(o)",
        1.25e-3,
        0.2e-3,
        2e-3,
        "I1 0 a PWL(0 0 1m 1m 2m 0)\nVS a 0 0\nVP p 0 1\n\
        R1 p o 1k\nW1 o 0 VS WX\n.model WX CSW(Ron=1 Roff=1Meg It=0.5m Ih=0.3m)\n.tran 0 2m 0 2u",
    ),
    kind(
        "S1",
        "V(o)",
        1.25e-3,
        0.0,
        2e-3,
        "V1 a 0 PWL(0 0 1m 1 2m 0)\nVP p 0 1\nR1 p o 1k\n\
        S1 o 0 a 0 SX\n.model SX VSWITCH(Ron=1 Roff=1Meg Von=0.8 Voff=0.2)\n.tran 0 2m 0 2u",
    ),
    kind(
        "W1",
        "V(o)",
        1.25e-3,
        0.0,
        2e-3,
        "I1 0 a PWL(0 0 1m 1m 2m 0)\nVS a 0 0\nVP p 0 1\n\
        R1 p o 1k\nW1 o 0 VS WX\n.model WX ISWITCH(Ron=1 Roff=1Meg Ion=0.8m Ioff=0.2m)\n.tran 0 2m 0 2u",
    ),
    // ---- A-devices
    kind(
        "A1",
        "V(q)",
        1.25e-3,
        0.2e-3,
        2e-3,
        "V1 a 0 PWL(0 0 1m 1 2m 0)\n\
        A1 a 0 0 0 0 0 q 0 SCHMITT Vt=0.5 Vh=0.3\nR1 q 0 1k\n.tran 0 2m 0 2u",
    ),
    // (an edge on its way through the gate)
    kind(
        "A1",
        "V(q)",
        1.02e-3,
        0.5e-3,
        3e-3,
        "V1 a 0 PWL(0 0 1m 0 1.001m 1)\n\
        A1 a 0 0 0 0 0 q 0 BUF Td=0.1m\nR1 q 0 1k\n.tran 0 1.3m 0 1u",
    ),
    kind(
        "A1",
        "V(q)",
        1.25e-3,
        0.2e-3,
        2e-3,
        "V1 d 0 PWL(0 1 1m 1 1.001m 0)\n\
        V2 c 0 PULSE(0 1 0.5m 1u 1u 0.1m 1.4m)\nA1 d 0 c 0 0 0 q 0 DFLOP\nR1 q 0 1k\n.tran 0 2.5m 0 2u",
    ),
    kind(
        "A1",
        "V(q)",
        1.25e-3,
        0.2e-3,
        5e-3,
        "V2 c 0 PULSE(0 1 50u 1u 1u 50u 100u)\n\
        A1 c 0 0 0 0 0 q 0 COUNTER cycles=7 duty=0.5\nR1 q 0 1k\n.tran 0 2.5m 0 2u",
    ),
    kind(
        "A2",
        "V(o)",
        1.3e-3,
        0.3e-3,
        1e-3,
        "V1 a 0 PULSE(-1 1 0.2m 1u 1u 0.5m 1m)\n\
        A2 0 a 0 0 0 0 o 0 OTA g=1m Iout=100u Rout=10k Cout=20n Vhigh=5 Vlow=-5\n.tran 0 3m 0 2u",
    ),
    kind(
        "A1",
        "V(a)",
        1.3e-3,
        0.0,
        2e-3,
        "V1 b 0 SIN(0 3 1k)\nR1 b a 1k\nV2 k 0 1\n\
        A1 k 0 0 0 0 0 a 0 VARISTOR Rclamp=10\nC1 a 0 10n\n.tran 0 3m 0 2u",
    ),
    kind(
        "A1",
        "V(q)",
        1.25e-3,
        0.2e-3,
        2e-3,
        "V1 a 0 SIN(0 1 700)\n\
        V2 c 0 PULSE(0 1 0.5m 1u 1u 0.1m 1.4m)\nA1 a 0 c 0 0 0 q 0 SAMPLEHOLD\nR1 q 0 1k\n\
        .tran 0 2.5m 0 2u",
    ),
    kind(
        "A1",
        "V(q)",
        1.23e-3,
        0.2e-3,
        2e-2,
        "V1 a 0 PWL(0 0 1m 1 3m 0)\n\
        A1 a 0 0 0 0 0 q 0 MODULATOR mark=5k space=1k\nR1 q 0 1k\n.tran 0 3m 0 1u",
    ),
    kind(
        "A1",
        "V(q)",
        1.3e-3,
        0.0,
        2e-3,
        "V1 a 0 SIN(0 1 1k)\nA1 a 0 0 0 0 0 q 0 DAC5\nV2 p 0 1\nR1 p q 10k\n\
        .tran 0 3m 0 2u",
    ),
    // ---- behavioral
    kind(
        "B1",
        "V(q)",
        1.3e-3,
        0.5e-3,
        2e-3,
        "V1 a 0 SIN(0 1 700)\nB1 q 0 V=delay(V(a),0.4m)\n\
        R1 q 0 1k\nB2 0 r I=1m*V(a)\nR2 r 0 R=1k+100*V(a)\n.tran 0 3m 0 2u",
    ),
    kind(
        "B1",
        "V(q)",
        1.3e-3,
        0.5e-3,
        1e-3,
        "V1 a 0 SIN(0 1 700)\nB1 q 0 V=idt(1k*V(a))\n\
        R1 q 0 1k\n.tran 0 3m 0 2u",
    ),
    kind(
        "B1",
        "V(q)",
        1.3e-3,
        0.5e-3,
        1e-3,
        "V1 a 0 SIN(0 1 700)\nB1 0 q I=ddt(1u*V(a))\n\
        R1 q 0 100k\nC1 q 0 1u\n.tran 0 3m 0 2u",
    ),
    kind(
        "B1",
        "V(q)",
        1.3e-3,
        0.4e-3,
        2e-3,
        "V1 a 0 SIN(0 1 700)\nR1 a b 1k\nC1 b 0 0.1u\n\
        B1 0 q I=V(b)+idt(1k*V(a))\nR2 q 0 1\n.tran 0 3m 0 2u",
    ),
    kind(
        "V=s",
        "V(o1)",
        1.25e-3,
        0.2e-3,
        2e-3,
        "V1 in 0 PWL(0 0 1m 1 2m 0)\nR1 o1 0 1k\n\
        .machine\n.state s0 0\n.state s1 1\n.rule s0 s1 V(in) > .8\n.rule s1 s0 V(in) < .2\n\
        .output (o1) state\n.endmachine\n.tran 0 2m 0 2u",
    ),
    kind(
        "N1",
        "V(q)",
        1.45e-3,
        0.2e-3,
        2e-3,
        ".hdl \"m.va\"\n.model MX st\nV1 a 0 PWL(0 0 1m 1 2m 0)\n\
        N1 a q 0 MX\nR1 q 0 1k\n.tran 0 2m 0 2u",
    ),
    // five edges are on their way through the DELAY; a part without one is in the same group
    kind(
        "D1",
        "V(q)",
        3.6e-6,
        3.1e-6,
        1e-3,
        "*?@ Start SIMPLIS\nV1 c 0 PULSE(0 5 0.5u 10n 10n 0.4u 1u)\n\
        !D1 q 0 c M IC=0\n!D2 z 0 c N IC=0\nR1 q 0 1k\nR2 z 0 1k\nC1 q 0 1n\n\
        .model M INV VOL=0 VOH=5 RIN=10Meg ROUT=50 HYSTWD=1 TH=2.5 DELAY=2.2u\n\
        .model N INV VOL=0 VOH=5 RIN=10Meg ROUT=50 HYSTWD=1 TH=2.5 DELAY=0\n.tran 0 7u 0 20n",
    ),
    // (a toggle flip-flop one clock edge after the other state)
    kind(
        "D1",
        "V(q)",
        3.6e-6,
        2.6e-6,
        1e-3,
        "*?@ Start SIMPLIS\nV1 c 0 PULSE(0 5 0.5u 10n 10n 0.4u 1u)\nV2 t 0 5\n\
        !D1 q z 0 t c M IC=0\nR1 q 0 1k\nR2 z 0 1k\nC1 q 0 1n\n\
        .MODEL M CLK_TFF TH=2.5 HYSTWD=1 RIN=10MEG ROUT=10 VOL=0 VOH=5 LOGIC=POS \
        TRIG_COND=0_TO_1\n.tran 0 8u 0 10n",
    ),
    // (saved while a change of the output waits, a count after the other state)
    kind(
        "A1",
        "V(q)",
        3.6e-6,
        2.6e-6,
        1e-3,
        "*?@ Start SIMPLIS\nV1 c 0 PULSE(0 5 0.5u 10n 10n 0.4u 1u)\nV2 e 0 5\n\
        A1 GND_REF=1 N_INPUT=3 N_OUTPUT=2 0 q z c e 0 MODEL=M\nR1 q 0 1k\nC1 q 0 1n\n\
        .MODEL M D_UP_COUNTER RIN=10MEG TH=2.5 HYSTWD=1 ROUT=10 VOL=0 VOH=5 MIN_CLK=1n \
        TRIG_COND=0_TO_1 CLK_TO_OUT_DELAY=0.3u SETUP_TIME=1n HOLD_TIME=1n ENABLE_DELAY=1n \
        RESET_TYPE=ASYNC RESET_LEVEL=1 RESET_DELAY=1n\n.tran 0 8u 0 10n",
    ),
    // (saved while a bridge to an analog node is on its way)
    kind(
        "q#0b",
        "V(q)",
        3.6e-6,
        2.8e-6,
        1e-3,
        "*?@ Start SIMPLIS\nV1 c 0 PULSE(0 5 0.5u 10n 10n 0.4u 1u)\n\
        A1 c q M\nR1 q 0 1k\nC1 q 0 1n\n.MODEL M d_inverter rise_delay=20n fall_delay=20n\n\
        .MODEL univ_adc adc_bridge in_low=2 in_high=3\n\
        .MODEL univ_dac dac_bridge t_rise=0.2u t_fall=0.2u\n.tran 0 8u 0 10n",
    ),
    kind(
        "A1",
        "V(q)",
        3.6e-6,
        2.8e-6,
        1e-3,
        "*?@ Start SIMPLIS\nV1 c 0 PULSE(0 5 0.5u 10n 10n 0.4u 1u)\n\
        A1 [c] [q] M\nR1 q 0 1k\nC1 q 0 1n\n.MODEL M d_logic_block file=T\n\
        .file T\nEDGE (CLOCK=in[0], WIDTH=2, DELAY=0.15u) n = 1;\n\
        LEVEL (CLOCK=in[0], WIDTH=1, DELAY=0.1u, SETUP=0.05u) l;\n\
        n = n + 1; l = n > 1; out[0] = l;\n.endf\n\
        .MODEL univ_adc adc_bridge in_low=2 in_high=3\n\
        .MODEL univ_dac dac_bridge t_rise=0.2u t_fall=0.2u\n.tran 0 8u 0 10n",
    ),
    // ---- lines and models with waves under way
    kind(
        "T1",
        "V(b)",
        6e-9,
        1e-9,
        2e-3,
        "V1 s 0 PULSE(0 1 2n 0.2n 0.2n 3n 100n)\nRS s a 25\n\
        T1 a 0 b 0 Z0=50 Td=5n\nRL b 0 1k\n.tran 0 40n 0 20p",
    ),
    kind(
        "O1",
        "V(b)",
        6e-9,
        1e-9,
        3e-3,
        "V1 s 0 PULSE(0 1 2n 0.2n 0.2n 3n 100n)\nRS s a 25\n\
        O1 a 0 b 0 LX\nRL b 0 1k\n.model LX LTRA(R=5 L=250n C=100p LEN=1)\n.tran 0 40n 0 20p",
    ),
    kind(
        "X1",
        "V(b)",
        1.7e-7,
        0.4e-7,
        5e-3,
        ".snp TP \"m.s2p\"\nV1 s 0 PULSE(0 1 100n 5n 5n 1 2)\n\
        RS s a 50\nX1 a b TP\nRL b 0 50\n.tran 0 400n 0 0.5n",
    ),
    kind(
        "X1",
        "V(p)",
        2.2e-9,
        0.5e-9,
        5e-3,
        ".ibis chip file=\"m.ibs\"\nVdd vdd 0 1.2\nVen en 0 1\n\
        Vin in 0 PWL(0 0 2n 0 2.002n 1 5n 1 5.002n 0)\nVt t 0 1.2\nR1 p t 50\n\
        X1 p in en NC vdd 0 chip model=M\n.tran 0 8n 0 5p",
    ),
];

fn name(k: &Kind) -> String {
    format!(
        "{}: {}",
        k.part,
        k.deck
            .lines()
            .find(|l| l.starts_with(k.part))
            .unwrap_or(k.deck)
    )
}

fn bits(w: &Waveforms, from: usize) -> Vec<u64> {
    let mut b: Vec<u64> = w.scale[from..].iter().map(|v| v.to_bits()).collect();
    b.extend(
        w.data
            .iter()
            .flat_map(|c| c[from..].iter().map(|v| v.to_bits())),
    );
    b
}

/// One go with a save point and a run from the state: the same bits, T0 and T1.
fn same_bits(c: &Circuit, at: f64) -> Result<(Waveforms, Arc<TranState>), String> {
    let (one, _, st) = try_run(&saving(c, at), ExecTier::Check).map_err(|e| e.to_string())?;
    let st = st.ok_or("no state")?;
    // the state's own point is the last row of the first part
    let k = one.scale.partition_point(|&t| t <= st.time);
    let mut rest = from(c, st.clone());
    for a in &mut rest.analyses {
        if let Analysis::Tran { tstop, .. } = a {
            // (the end of the run to the bit, whatever the subtraction rounds to)
            let end = tstop_of(c);
            while st.time + *tstop < end {
                *tstop = tstop.next_up();
            }
            while st.time + *tstop > end {
                *tstop = tstop.next_down();
            }
            assert_eq!(st.time + *tstop, end, "take another time for the state");
        }
    }
    let (two, _, _) = try_run(&rest, ExecTier::Check).map_err(|e| e.to_string())?;
    if bits(&one, k) != bits(&two, 1) {
        let n = (one.scale[k..].iter().zip(&two.scale[1..]))
            .take_while(|(a, b)| a == b)
            .count();
        let at = |w: &Waveforms, k: usize| {
            let row: Vec<f64> = w.data.iter().filter_map(|c| c.get(k).copied()).collect();
            (w.scale.get(k).copied(), row)
        };
        return Err(format!(
            "other bits ({} and {} rows), times differ from row {n}\n{:?}\n{:?}",
            one.scale.len() - k,
            two.scale.len() - 1,
            at(&one, k + n),
            at(&two, 1 + n)
        ));
    }
    // and its first row is that point
    for (a, (x, y)) in one.columns.iter().zip(one.data.iter().zip(&two.data)) {
        // (the currents of a trapezoidal step are written as means)
        if a.starts_with('V') && (x[k - 1] - y[0]).abs() > 1e-6 * fmax(x[k - 1].abs(), 1e-3) {
            return Err(format!(
                "{a} at the state: {:e}, first row {:e}",
                x[k - 1],
                y[0]
            ));
        }
    }
    Ok((one, st))
}

fn check(k: &Kind) -> Result<String, String> {
    let c = circuit(k.deck);
    let whole = run(&c, ExecTier::T1).0;
    let (one, st) = same_bits(&c, k.at)?;
    let d = distance(&whole, &one, k.see, k.at);
    if d.is_nan() || d > k.tol {
        return Err(format!(
            "{d:.2e} from the run without a save point, limit {:.0e}",
            k.tol
        ));
    }
    if k.wrong == 0.0 {
        return Ok(format!("{d:.1e}"));
    }
    // the same with the memory of another time
    let old = run(&saving(&c, k.wrong), ExecTier::T1).2.unwrap();
    let mut bad = (*st).clone();
    let (mut n, all) = (
        0,
        bad.parts.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
    );
    for (p, o) in bad.parts.iter_mut().zip(&old.parts) {
        if p.name.eq_ignore_ascii_case(k.part) || k.part == "V=s" && p.kind.contains("machine") {
            (p.slots, p.flows) = (o.slots.clone(), o.flows.clone());
            (p.decisions, p.words) = (o.decisions.clone(), o.words.clone());
            n += 1;
        }
    }
    if n == 0 {
        return Err(format!("no part of this name among {all:?}"));
    }
    let wrong = match try_run(&from(&c, Arc::new(bad)), ExecTier::T1) {
        Ok(r) => r.0,
        Err(e) => return Ok(format!("{d:.1e}, wrong memory refused: {e}")),
    };
    let w = distance(&whole, &wrong, k.see, k.at);
    if w < 3.0 * k.tol {
        return Err(format!(
            "{d:.2e}, but only {w:.2e} with a wrong memory: the deck shows nothing"
        ));
    }
    Ok(format!("{d:.1e}, with a wrong memory {w:.1e}"))
}

#[test]
fn every_kind_keeps_its_memory() {
    let mut failed = vec![];
    for k in KINDS {
        let r = std::panic::catch_unwind(|| check(k))
            .unwrap_or_else(|e| Err(e.downcast_ref::<String>().cloned().unwrap_or_default()));
        match r {
            Ok(s) => println!("ok   {}: {s}", name(k)),
            Err(s) => {
                println!("FAIL {}: {s}", name(k));
                failed.push(name(k));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// A kind that is registered and has no deck above fails here.
#[test]
fn every_registered_kind_has_a_deck() {
    let mut seen = BTreeSet::new();
    for k in KINDS {
        let c = circuit(k.deck);
        for i in 0..c.instances.len() as u32 {
            let kind = fs_dev::registry().iter().find(|k| k.handles(&c, i));
            seen.extend(kind.map(|k| k.key()));
        }
    }
    let missing: Vec<_> = (fs_dev::registry().iter().map(|k| k.key()))
        // (a coupling is a part of its inductors)
        .filter(|k| !seen.contains(k) && *k != "lt:elem:K")
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}

const BUCK: &str = "V1 in 0 12\nVG g 0 PULSE(0 1 0 5n 5n 0.4u 1u)\nS1 in sw g 0 SX\nD1 0 sw DX\n\
    L1 sw out 4.7u\nC1 out x 22u\nR2 x 0 5m\nRload out 0 5\n\
    .model SX SW(Ron=20m Roff=1Meg Vt=0.5 Vh=0.1)\n.model DX D(IS=1n CJO=100p TT=5n)\n\
    .tran 0 60u 0 10n";

/// Save points where the step control is busy: at the start and the end of the run, in a switch
/// edge, one step after the switch, at the corners of the source, between two points.
#[test]
fn bad_places() {
    let c = circuit(BUCK);
    let whole = run(&c, ExecTier::T1).0;
    for at in [
        1e-12,
        30e-6,
        30.002e-6,
        30.0025e-6,
        30.0026e-6,
        30.005e-6,
        30.4025e-6,
        30.405e-6,
        30.4051e-6,
        30.41e-6,
        30.777_777e-6,
        59.999_999e-6,
    ] {
        let (one, _) = same_bits(&c, at).unwrap_or_else(|e| panic!("{at}: {e}"));
        let d = distance(&whole, &one, "V(out)", at);
        println!("{at:e}: {d:.1e}");
        assert!(d < 1e-4, "{at}: {d}");
    }
    // at the very end: the run itself, bit by bit, and its state
    let (w, _, st) = run(&saving(&c, 60e-6), ExecTier::T1);
    assert_eq!(bits(&w, 0), bits(&whole, 0));
    assert!((st.unwrap().time - 60e-6).abs() < 1e-18);
    for at in [0.0, -1e-6, 61e-6, f64::NAN] {
        let e = try_run(&saving(&c, at), ExecTier::T1).map(|r| r.1.points);
        assert!(
            e.unwrap_err().to_string().contains("outside the run"),
            "{at}"
        );
    }
}

/// Another load, coil and capacitor from the saved state: the capacitor's voltage and the coil's
/// current go on, then the closed form of the new circuit holds.
#[test]
fn changed_values_keep_voltage_and_current() {
    let rc = |r: &str, c: &str, end: &str| {
        circuit(&format!(
            "V1 a 0 1\nR1 a b {r}\nC1 b 0 {c}\n.ic V(b)=0\n.tran 0 {end} 0 1u"
        ))
    };
    let c = rc("1k", "1u", "3m");
    let st = run(&saving(&c, 1e-3), ExecTier::T1).2.unwrap();
    let v0 = st.get("b").unwrap();
    let want = 1.0 - fs_libm::exp(-1.0);
    assert!((v0 - want).abs() < 1e-5, "{v0} {want}");
    let mut c2 = rc("2k", "3u", "6m").clone();
    c2.tran_start = Some(st);
    let (w, s, _) = run(&c2, ExecTier::Check);
    let note = s.notes.join("\n");
    assert!(note.contains("r1, c1") || note.contains("R1, C1"), "{note}");
    for t in [0.0, 1e-4, 1e-3, 5e-3] {
        let v = at(&w, column(&w, "V(b)"), 1e-3 + t);
        let want = 1.0 + (v0 - 1.0) * fs_libm::exp(-t / 6e-3);
        assert!((v - want).abs() < 2e-5, "{t}: {v} {want}");
    }
    let rl = |l: &str| {
        circuit(&format!(
            "V1 a 0 1\nR1 a b 10\nL1 b 0 {l}\n.ic I(L1)=0\n.tran 0 3m 0 1u"
        ))
    };
    let st = run(&saving(&rl("10m"), 1e-3), ExecTier::T1).2.unwrap();
    let i0 = st.get("I(L1)").unwrap();
    assert!((i0 - 0.1 * (1.0 - fs_libm::exp(-1.0))).abs() < 1e-5, "{i0}");
    let mut c2 = rl("30m").clone();
    c2.tran_start = Some(st);
    let w = run(&c2, ExecTier::Check).0;
    for t in [0.0, 1e-4, 1e-3, 2.5e-3] {
        let i = at(&w, column(&w, "I(L1)"), 1e-3 + t);
        let want = 0.1 + (i0 - 0.1) * fs_libm::exp(-t / 3e-3);
        assert!((i - want).abs() < 1e-5, "{t}: {i} {want}");
    }
}

/// What does not fit is refused with its name.
#[test]
fn misfits_are_named() {
    let c = circuit(BUCK);
    let st = run(&saving(&c, 10e-6), ExecTier::T1).2.unwrap();
    for (old, new, want) in [
        (
            "L1 sw out 4.7u",
            "L1 out sw 4.7u",
            "L1 was connected to other nodes",
        ),
        ("L1 sw out 4.7u", "L1 sw out 4.7u\nC9 out 0 1u", "C9 is new"),
        ("C1 out x 22u", "R9 out x 1k", "C1 is missing"),
        (
            "DX D(IS=1n CJO=100p TT=5n)",
            "DX D(Ron=1 Roff=1Meg)",
            "D1 was another kind of part",
        ),
    ] {
        let mut b = circuit(&BUCK.replace(old, new)).clone();
        b.tran_start = Some(st.clone());
        let e = try_run(&b, ExecTier::T1).map(|r| r.1.points).unwrap_err();
        let e = e.to_string().to_lowercase();
        assert!(e.contains(&want.to_lowercase()), "{new}: {e}");
    }
    // a part without memory may come or go
    let mut b =
        circuit(&BUCK.replace("Rload out 0 5", "Rload out 0 5\nR9 out n 1\nR8 n 0 1")).clone();
    b.tran_start = Some(st);
    run(&b, ExecTier::Check);
}

/// A source with the word `inject` is still until the save point and starts there, bit by bit as
/// one whose delay is that time.
#[test]
fn injected_sources_start_at_the_save_point() {
    use fs_ir::{Param, Value};
    let deck = |w: &str| format!("V1 a 0 1\nR1 a b 1k\nC1 b 0 1u\nI1 0 b {w}\n.tran 0 6m 0 2u");
    let t0 = 2e-3;
    for (w, late) in [
        ("SIN(0.1m 1m 2k 0.5m 100 30)", "SIN(0.1m 1m 2k 2.5m 100 30)"),
        (
            "PULSE(0.1m 1m 0 1u 1u 0.3m 1m)",
            "PULSE(0.1m 1m 2m 1u 1u 0.3m 1m)",
        ),
        (
            "EXP(0.1m 1m 0 0.1m 1m 0.2m)",
            "EXP(0.1m 1m 2m 0.1m 3m 0.2m)",
        ),
        ("PWL(0 0.1m 1m 1m 2m 0)", "PWL(2m 0.1m 3m 1m 4m 0)"),
    ] {
        let mut c = circuit(&deck(w)).clone();
        let i1 = c
            .instances
            .iter_mut()
            .find(|i| i.name.eq_ignore_ascii_case("I1"));
        i1.unwrap().params.push(Param {
            key: fs_core::INJECT.into(),
            value: Value::Num(1.0),
        });
        // the run that keeps the state and goes on, and one from the state
        let (one, st) = same_bits(&c, t0).unwrap_or_else(|e| panic!("{w}: {e}"));
        let (want, _) = same_bits(&circuit(&deck(late)), t0).unwrap();
        assert_eq!(bits(&one, 0), bits(&want, 0), "{w}");
        // a settling run that does not know the time: the first value all the time
        let mut end = c.clone();
        end.tran_save = Some(TranSave::default());
        let (still, _, s) = run(&end, ExecTier::Check);
        let v = column(&still, "I(I1)");
        assert!(v.iter().all(|x| (x - v[0]).abs() < 1e-12), "{w}");
        // from its state at another time: the same wave
        let mut late = c.clone();
        late.tran_start = s;
        let late = run(&late, ExecTier::Check).0;
        let mut now = c.clone();
        now.tran_start = Some(st);
        let now = run(&now, ExecTier::Check).0;
        for t in [1e-5, 0.4e-3, 0.9e-3, 1.7e-3, 3.1e-3] {
            let a = at(&late, column(&late, "I(I1)"), 6e-3 + t);
            let b = at(&now, column(&now, "I(I1)"), t0 + t);
            assert!((a - b).abs() < 5e-6, "{w} {t}: {a} {b}");
        }
    }
}

/// Saves `old` at `t0` and goes on with `new`.
fn go_on(old: &str, new: &str, t0: f64) -> Result<Waveforms, SimError> {
    let st = run(&saving(&circuit(old), t0), ExecTier::T1).2.unwrap();
    let c = circuit(new);
    try_run(&from(&c, st), ExecTier::Check).map(|r| r.0)
}

/// The phase shift of `PTF` goes on from the slope of the last two points, whose distance is kept.
#[test]
fn excess_phase_goes_on() {
    let d = "V1 b 0 SIN(0.7 0.01 100Meg)\nV2 v 0 5\nR1 v c 1k\nQ1 c b 0 QX\n\
             .model QX NPN(IS=2e-15 BF=100 TF=2n PTF=30)\n.tran 0 40n 0 10p";
    let w = run(&circuit(d), ExecTier::T1).0;
    let g = go_on(d, d, 21.5e-9).unwrap();
    for t in [21.52e-9, 21.6e-9, 22.1e-9, 25e-9] {
        let (a, b) = (at(&w, column(&w, "V(c)"), t), at(&g, column(&g, "V(c)"), t));
        assert!((a - b).abs() < 5e-4, "{t:e}: {a} {b}");
    }
}

/// Every charge of a part with other values is formed again at the voltage that goes on: a
/// circuit at rest stays there, whatever way the value was given.
#[test]
fn changed_charges_keep_the_voltage() {
    let q = "V1 a 0 1\nR1 a b 1k\nC1 b 0 Q=";
    let l = "V1 a 0 1\nR1 a b 10\nL1 b 0 Rser=0 Flux=";
    let d = "V1 a 0 1\nR1 a b 10k\nD1 0 b DX\n.model DX D(IS=10p CJO=1n)\n.tran 0 2m 0 1u";
    let ota = "V1 a 0 1\nA2 0 a 0 0 0 0 o 0 OTA g=1m Iout=100u Rout=10k Vhigh=5 Vlow=-5";
    let end = "\n.tran 0 2m 0 1u";
    let mut bad = vec![];
    for (old, new, see, want) in [
        (
            format!("{q}1u*x{end}"),
            format!("{q}2u*x{end}"),
            "V(b)",
            1.0,
        ),
        (
            format!("{l}10m*x{end}"),
            format!("{l}20m*x{end}"),
            "I(L1)",
            0.1,
        ),
        (
            format!("{q}1u*(1+0.01*(temp-25))*x\n.temp 25{end}"),
            format!("{q}1u*(1+0.01*(temp-25))*x\n.temp 75{end}"),
            "V(b)",
            1.0,
        ),
        (
            format!("{d}\n.temp 25"),
            format!("{d}\n.temp 75"),
            "V(b)",
            1.0,
        ),
        (
            format!("{ota} Cout=20n{end}"),
            format!("{ota} Cout=40n{end}"),
            "V(o)",
            1.0,
        ),
    ] {
        let w = go_on(&old, &new, 1e-3).unwrap();
        for t in [1.0000001e-3, 1.01e-3, 1.5e-3] {
            let v = at(&w, column(&w, see), t);
            if (v - want).abs() > 2e-3 * want {
                bad.push(format!("{new}\n{t:e}: {v}"));
            }
        }
    }
    // a wider transistor: the source node stays and then moves on slowly
    for level in 1..=3 {
        let m = |w: &str| {
            format!(
                "V1 d 0 5\nV2 g 0 3\nR1 s 0 100\nM1 d g s 0 NX W={w} L=10u\n\
                 .model NX NMOS(LEVEL={level} VTO=1 KP=100u TOX=50n)\n.tran 0 10n 0 10p"
            )
        };
        let w = go_on(&m("100u"), &m("200u"), 5e-9).unwrap();
        let y = column(&w, "V(s)");
        for t in [5.0000001e-9, 5.01e-9] {
            let v = at(&w, y, t);
            if (v - y[0]).abs() > 0.03 {
                bad.push(format!("level {level}, {t:e}: {} {v}", y[0]));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// What the state cannot give is refused: waves of the time before a longer delay, the states of
/// a model fitted to other data, a capacitor with a series resistance for one without.
#[test]
fn what_is_not_in_the_state_is_refused() {
    let v = "V1 a 0 PWL(0 0 0.4m 0 0.8m 2)\n";
    let b = |td: &str| format!("{v}B1 q 0 V=delay(V(a),{td})\nR1 q 0 1k\n.tran 0 2m 0 5u");
    let t =
        |td: &str| format!("{v}R1 a b 50\nT1 b 0 q 0 Z0=50 Td={td}\nR2 q 0 50\n.tran 0 2m 0 5u");
    let c = |r: &str| format!("{v}R1 a b 1k\nC1 b 0 1u Rser={r}\n.tran 0 2m 0 5u");
    let o = |len: &str| {
        format!(
            "{v}R1 a b 50\nO1 b 0 q 0 LX\nR2 q 0 50\n\
             .model LX LTRA(LEN={len} R=0.1 L=250n C=100p)\n.tran 0 2m 0 5u"
        )
    };
    // (made for the edges: `fmax=` of the line in both runs)
    const PULSE: &str = "PULSE(0 1 1.0005m 0.1u 0.1u 5u 1m)";
    let line = |v: &str, f: &str| {
        format!(
            "V1 a 0 {v}\nR1 a b 50\nO1 b 0 q 0 LX {f}\nR2 q 0 1k\n\
             .model LX LTRA(LEN=10 R=0.1 L=250n C=100p)\n.tran 0 1.1m 0 1u"
        )
    };
    let mut bad = vec![];
    for (old, new, want) in [
        (b("0.1m"), b("0.5m"), "b1: its delay is longer"),
        (t("0.1m"), t("0.5m"), "t1: its delay is longer"),
        (c("0"), c("10"), "c1 has a series resistance in one"),
        (c("10"), c("0"), "c1 has a series resistance in one"),
        (o("10"), o("20"), "o1 has other data"),
        (t("0.1m"), t("0.1m").replace("Z0=50", "Z0=75"), "t1: its z0"),
    ] {
        let e = match go_on(&old, &new, 1e-3) {
            Ok(_) => "it runs".into(),
            Err(e) => e.to_string().to_lowercase(),
        };
        if !e.contains(want) {
            bad.push(format!("{new}: {e}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    // the model of a line reaches as far as the sources of the first run ask for
    let st = run(&saving(&circuit(&line("1", "")), 1e-3), ExecTier::T1).2;
    let c = from(&circuit(&line(PULSE, "")), st.unwrap());
    let e = plan(&c, &PlanOptions::default()).map(|_| ()).unwrap_err();
    assert!(format!("{e:?}").contains("give fmax="), "{e:?}");
    // with fmax= the pulse after the save point is the one of a run without it
    let (old, new) = (line("0", "fmax=20Meg"), line(PULSE, "fmax=20Meg"));
    let (g, w) = (
        go_on(&old, &new, 1e-3).unwrap(),
        run(&circuit(&new), ExecTier::T1).0,
    );
    for t in [1.0006e-3, 1.003e-3, 1.007e-3] {
        let (x, y) = (at(&g, column(&g, "V(q)"), t), at(&w, column(&w, "V(q)"), t));
        assert!((x - y).abs() < 2e-3, "{t:e}: {x} {y}");
    }
    // a shorter delay, and a longer one while the state still has the start of the run
    for (old, new, t0) in [
        (b("0.1m"), b("0.05m"), 1e-3),
        (t("0.1m"), t("0.05m"), 1e-3),
        (b("0.3m"), b("0.5m"), 0.2e-3),
    ] {
        let (g, w) = (
            go_on(&old, &new, t0).unwrap(),
            run(&circuit(&new), ExecTier::T1).0,
        );
        for t in [1.2e-3, 1.7e-3] {
            let (x, y) = (at(&g, column(&g, "V(q)"), t), at(&w, column(&w, "V(q)"), t));
            assert!((x - y).abs() < 2e-3, "{new}\n{t:e}: {x} {y}");
        }
    }
}

/// A gate whose edge is due at the save point does not make the first step 0, which the parts with
/// a memory would take for a new operating point.
#[test]
fn an_edge_that_is_due_makes_no_step_of_zero() {
    let d = "V1 a 0 PWL(0 0 50u 0 50.001u 1)\nA1 a 0 0 0 0 0 q 0 BUF Td=10n\nR1 q 0 1k\n\
             V2 c 0 PWL(0 0 10u 0 11u 1 20u 1 21u 0.5)\n\
             .machine\n.state s0 0\n.state s1 1\n.rule s0 s1 V(c)>0.8\n\
             .rule s1 s0 V(c)<0.2\n.output (o) state\n.endmachine\nR2 o 0 1k\n.tran 0 100u";
    // (the output edge is due at 50.0105 us, where a time point lies)
    for ulps in 0..4 {
        let t0 = f64::from_bits(50.0105e-6_f64.to_bits() + ulps);
        let g = go_on(d, d, t0).unwrap();
        let (y, q) = (column(&g, "V(o)"), column(&g, "V(q)"));
        assert!(
            y.iter().all(|v| (v - 1.0).abs() < 1e-3),
            "{t0:e}: {:?}",
            &y[..3]
        );
        assert!((q[q.len() - 1] - 1.0).abs() < 1e-3);
        assert!(g.scale.windows(2).all(|w| w[1] > w[0]), "{t0:e}");
    }
}

/// The defaults of EXP come from the step limit of the run that saved, wherever it was given.
#[test]
fn exp_defaults_go_on() {
    let d = |o: &str| format!("V1 a 0 EXP(0 1 5u 0 15u)\nR1 a 0 1k\n{o}");
    let (option, card) = (d(".options maxstep=1u\n.tran 0 20u"), d(".tran 0 20u 0 1u"));
    let w = run(&circuit(&card), ExecTier::T1).0;
    for (old, new) in [(&option, &card), (&card, &option)] {
        let g = go_on(old, new, 5.0005e-6).unwrap();
        for t in [5.0005e-6, 5.0006e-6, 5.001e-6] {
            let v = at(&g, column(&g, "V(a)"), t);
            let want = 1.0 - fs_libm::exp(-(t - 5e-6) / 1e-9);
            assert!((v - want).abs() < 0.02, "{t:e}: {v} {want}");
        }
        assert!(w.scale.len() > 10);
    }
}
