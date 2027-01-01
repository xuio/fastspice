//! M1 core features against LTspice probes (`tests/decks/core/*.net`, fixtures in
//! `tests/fixtures/ltspice/core/*.json`, LTspice 17.2.4 double-precision raw files): `.ic`
//! without `uic` (OP holds), `.nodeset`, capacitor-only nodes (the OP capacitor conductance
//! and floating-node shunt), `cshunt`, `startup`, `tstart` rows, row flags and output metadata.
//! Every run is in check mode (T0 and T1 in lockstep, bitwise) and compared with a T1 run.

use std::path::PathBuf;

use fs_core::{ExecTier, PlanOptions, RunStats, Sim, plan};
use fs_ir::Circuit;
use fs_ir::output::FlaggedWaveforms;
use serde_json::Value;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn deck(name: &str) -> Circuit {
    let p = root().join(format!("tests/decks/core/{name}.net"));
    let d = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
    assert!(!d.has_errors(), "{name}: {}", d.render_diagnostics());
    d.circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone)
        .expect("one circuit")
}

struct Lt {
    names: Vec<String>,
    rows: Vec<Vec<f64>>,
}

fn fixture(name: &str) -> Lt {
    let p = root().join(format!("tests/fixtures/ltspice/core/{name}.json"));
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    let names = v["names"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap().to_lowercase())
        .collect();
    let rows = v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            r.as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_f64().unwrap())
                .collect()
        })
        .collect();
    Lt { names, rows }
}

impl Lt {
    fn col(&self, name: &str) -> usize {
        self.names
            .iter()
            .position(|n| n == name)
            .unwrap_or_else(|| panic!("LTspice column {name} not in {:?}", self.names))
    }
    fn at0(&self, name: &str) -> f64 {
        self.rows[0][self.col(name)]
    }
    /// Linear interpolation of a column at time t (time column 0, `offset` added).
    fn at(&self, name: &str, t: f64, offset: f64) -> f64 {
        let c = self.col(name);
        let k = self
            .rows
            .iter()
            .position(|r| r[0] + offset >= t)
            .unwrap_or(self.rows.len() - 1)
            .max(1);
        let (a, b) = (&self.rows[k - 1], &self.rows[k]);
        let (ta, tb) = (a[0] + offset, b[0] + offset);
        if tb <= ta {
            return b[c];
        }
        a[c] + (b[c] - a[c]) * (t - ta) / (tb - ta)
    }
}

fn wcol(w: &FlaggedWaveforms, name: &str) -> usize {
    w.waves
        .columns
        .iter()
        .position(|c| c.to_lowercase() == name)
        .unwrap_or_else(|| panic!("column {name} not in {:?}", w.waves.columns))
}

fn at(w: &FlaggedWaveforms, name: &str, t: f64) -> f64 {
    let c = wcol(w, name);
    let s = &w.waves.scale;
    let k = s.iter().position(|&x| x >= t).unwrap_or(s.len() - 1).max(1);
    let (ta, tb) = (s[k - 1], s[k]);
    let (a, b) = (w.waves.data[c][k - 1], w.waves.data[c][k]);
    if tb <= ta {
        return b;
    }
    a + (b - a) * (t - ta) / (tb - ta)
}

fn bits(w: &FlaggedWaveforms) -> Vec<Vec<u64>> {
    let mut v = vec![
        w.waves
            .scale
            .iter()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>(),
    ];
    v.extend(
        w.waves
            .data
            .iter()
            .map(|c| c.iter().map(|x| x.to_bits()).collect()),
    );
    v
}

/// Check mode and T1; bitwise equal; returns the T1 run.
fn run(c: &Circuit) -> (FlaggedWaveforms, RunStats) {
    let p = plan(c, &PlanOptions::default()).unwrap_or_else(|d| panic!("{d:?}"));
    let mut out = Vec::new();
    for tier in [ExecTier::Check, ExecTier::T1] {
        let mut sim = Sim::new(&p).unwrap();
        let mut w = FlaggedWaveforms::default();
        let mut st = sim.run_tran(tier, &mut w).unwrap_or_else(|e| panic!("{e}"));
        st.tier = "";
        out.push((w, st));
    }
    assert_eq!(bits(&out[0].0), bits(&out[1].0), "check vs T1 rows");
    assert_eq!(out[0].0.flags, out[1].0.flags);
    assert_eq!(out[0].1, out[1].1, "check vs T1 stats");
    out.pop().unwrap()
}

fn close(a: f64, b: f64, rel: f64, abs: f64) -> bool {
    (a - b).abs() <= rel * fs_spec::fmax(a.abs(), b.abs()) + abs
}

#[track_caller]
fn assert_close(what: &str, ours: f64, lt: f64, rel: f64, abs: f64) {
    assert!(
        close(ours, lt, rel, abs),
        "{what}: ours {ours:e} LTspice {lt:e}"
    );
}

/// OP row vs LTspice for the listed columns.
#[track_caller]
fn op_row(name: &str, cols: &[&str], rel: f64) -> FlaggedWaveforms {
    let (w, _) = run(&deck(name));
    let lt = fixture(name);
    for &c in cols {
        let ours = w.waves.data[wcol(&w, c)][0];
        println!("{name} {c}: ours {ours:.17e} LTspice {:.17e}", lt.at0(c));
        assert_close(&format!("{name} {c}"), ours, lt.at0(c), rel, 0.0);
    }
    w
}

#[test]
fn ic_without_uic_holds_the_node_in_the_op() {
    // rows without branch columns: exact (row replaced, diagonal 1)
    let w = op_row("ic_hold", &["v(out)", "v(a)", "i(v1)"], 1e-15);
    assert_eq!(w.waves.data[wcol(&w, "v(out)")][0], 2.0);
    op_row("ic_hold2", &["v(out)", "i(v1)"], 1e-15);
    // a held V-source node (branch column): 1e10 conductance, I(V2) = 1e10*(1 - 3)
    op_row("ic_hold3", &["v(out)", "v(b)", "i(v1)", "i(v2)"], 1e-12);
    // inductor branch column on the held row; resistor-only row exact
    let w = op_row("ic_hold4", &["v(out)", "v(f)", "i(v1)"], 1e-12);
    assert_eq!(w.waves.data[wcol(&w, "v(f)")][0], 0.5);
    // released at the first step: the RC relaxes from 2 V toward 2.5 V like LTspice
    let (w, _) = run(&deck("ic_hold"));
    let lt = fixture("ic_hold");
    for t in [0.5e-3, 1e-3, 2e-3, 4e-3] {
        assert_close(
            "ic_hold v(out)",
            at(&w, "v(out)", t),
            lt.at("v(out)", t, 0.0),
            1e-4,
            0.0,
        );
    }
}

#[test]
fn nodeset_is_a_released_op_hint() {
    // a linear divider ends at its solution, not at the hint
    op_row("nodeset_linear", &["v(out)"], 1e-14);
    // a bistable node: the hint selects the branch (LTspice: 2 with the nodeset, 0 without)
    op_row("nodeset_bistable2", &["v(out)", "v(x)"], 1e-12);
    let (w, _) = run(&deck("nodeset_none2"));
    assert_eq!(w.waves.data[wcol(&w, "v(out)")][0], 0.0);
}

#[test]
fn capacitor_only_nodes_get_the_ltspice_op_shunts() {
    // capacitors conduct C*1e-12 at the OP, a floating node gets 1e-12 S to ground
    op_row("cap_op_1f", &["v(out)", "v(y)"], 1e-13);
    op_row("caponly", &["v(b)", "v(a)"], 1e-9);
    op_row("caponly_gmin", &["v(b)"], 1e-9);
    // tied by 1 Gohm: not floating, no shunt
    op_row("caponly_r", &["v(b)"], 1e-9);
    // b - L1 - c: one shunt for the group, at c (LTspice warns about C only)
    let c = deck("caponly_l");
    let p = plan(&c, &PlanOptions::default()).unwrap();
    assert_eq!(p.floating_nodes(), vec!["c"]);
    // LTspice's own value here (1.1259e-6) is off its model by 13 %; ours is the model's
    let (w, _) = run(&c);
    assert_close(
        "caponly_l v(c)",
        w.waves.data[wcol(&w, "v(c)")][0],
        9.99996e-7,
        1e-5,
        0.0,
    );
    // the transient after the OP follows LTspice (capacitive divider of the PULSE step)
    let (w, _) = run(&deck("caponly"));
    let lt = fixture("caponly");
    for t in [0.5e-3, 1.5e-3, 2.5e-3] {
        assert_close(
            "caponly v(b)",
            at(&w, "v(b)", t),
            lt.at("v(b)", t, 0.0),
            1e-4,
            1e-9,
        );
    }
    // a capacitor-only island without any path to ground: LTspice fails with "Singular
    // matrix" in the transient; the planner declines it
    let e = plan(&deck("caponly_island"), &PlanOptions::default()).unwrap_err();
    assert_eq!(e.key, "lt:floating:island");
}

/// A resistance whose tempco(s) change its sign (to zero included) keeps the signed value
/// and LTspice 17.2.4 writes one warning line per resistor, grouped by model in order of first
/// use, after the floating-node lines (LTspice logs tcn.log).
#[test]
fn tempco_sign_change_warnings_match_ltspice() {
    let warn = |name: &str| {
        plan(&deck(name), &PlanOptions::default())
            .unwrap()
            .floating_warnings()
            .to_vec()
    };
    let w =
        |s: &str| format!("WARNING: Resistance changed sign due to its tempco(s).  Resistor:{s}");
    assert_eq!(
        warn("r_tcsign1"),
        vec![
            w("ri1"),
            w("ri2"),
            w("rnt"),
            w("r1 Model:ra"),
            w("r3 Model:ra"),
            w("r2 Model:rb"),
            w("r5 Model:rb"),
        ]
    );
    assert_eq!(
        warn("r_tcsign2"),
        vec![
            "WARNING: Node FL is floating.".to_string(),
            w("U2:rq Model:rx"),
            w("Outer:inner:rq Model:rx"),
            w("rtop Model:rx"),
            w("Outer:rz"),
        ]
    );
    // subcircuit-local models: LTspice names them by the path without the X, in lower case
    // (LTspice 17.2.4 log)
    assert_eq!(
        warn("r_tcsign3"),
        vec![
            w("U1:rv1 Model:u1:res1"),
            w("Outer:inner:rv1 Model:outer:inner:res1"),
        ]
    );
}

/// LTspice 17.2.4's model-parameter limits give one WARNING line
/// per model and rule after the node warnings; no value changes (survey and LTspice probes)
/// Models inside the limits give no line.
#[test]
fn model_parameter_limit_warnings() {
    let w = plan(&deck("model_limits"), &PlanOptions::default())
        .unwrap()
        .floating_warnings()
        .to_vec();
    let used = "LTspice limits it to";
    assert_eq!(
        w,
        vec![
            format!("WARNING: Diode model dsmall: emission coefficient N=0.01 is below 0.1; {used} 0.1, fastspice uses it as given."),
            format!("WARNING: Diode model dsmall: activation energy EG=0.05 is below 0.1; {used} 0.1, fastspice uses it as given."),
            "WARNING: Diode model dsmall: coefficient FC=1 limited to 0.95 (as LTspice).".to_string(),
            format!("WARNING: Diode model u1:dsub: emission coefficient N=0.001 is below 0.1; {used} 0.1, fastspice uses it as given."),
            "WARNING: BJT model qfc: coefficient FC=2 limited to 0.9999 (as LTspice).".to_string(),
            "WARNING: BJT model qfc: grading coefficient MJC=1.5 is above 1; used as given (as LTspice).".to_string(),
            "WARNING: BJT model qfc: Early voltage VAF=-10 is negative; ignored (no Early effect, as LTspice).".to_string(),
            "WARNING: JFET model jfc: depletion cap. coefficient FC=1 limited to 0.95 (as LTspice).".to_string(),
        ]
    );
}

/// Diode limits (accuracy over
/// LTspice parity): FC above 0.95 is limited to 0.95 as LTspice 17.2.4 does (FC >= 1 failed
/// with a device evaluation error); N and EG below 0.1 stay as given, where LTspice limits them
/// to 0.1 (N = 0.01: LTspice v(kn) 0.0653 V; EG = 0 at 75 C: LTspice 0.6949 V): the fastspice
/// values are the SPICE diode law with the given parameters.
#[test]
fn diode_parameter_limits() {
    let (w, _) = run(&deck("model_limits_diode"));
    let col = |n: &str| &w.waves.data[wcol(&w, n)];
    for (a, b) in col("v(k)").iter().zip(col("v(k2)")) {
        assert_close("fc=2 vs fc=0.95", *a, *b, 1e-9, 1e-12);
    }
    let vmax = col("v(k)").iter().cloned().fold(f64::MIN, fs_spec::fmax);
    assert_close("vmax (fc limited to 0.95)", vmax, 0.614977, 2e-3, 0.0);
    // v = N vt(T) ln(I/IS(T) + 1), I = (1 V - v)/1k; IS(T) = IS (T/TNOM)^(XTI/N) e^(...EG)
    let diode_v = |n: f64, tk: f64, is_t: f64| {
        let vt = 1.380_649e-23 * tk / 1.602_176_634e-19;
        let mut v = 0.5;
        for _ in 0..50 {
            v = n * vt * fs_libm::log((1.0 - v) / 1e3 / is_t + 1.0);
        }
        v
    };
    let ratio: f64 = 348.15 / 300.15;
    assert_close(
        "N=0.01 kept",
        col("v(kn)")[0],
        diode_v(0.01, 300.15, 1e-14),
        1e-4,
        0.0,
    );
    let eg0 = diode_v(1.0, 348.15, 1e-14 * ratio * ratio * ratio);
    assert_close("EG=0 kept (75 C)", col("v(ke)")[0], eg0, 1e-4, 0.0);
}

/// BJT limits: a negative VAF/VAR is ignored (no
/// Early effect) as LTspice 17.2.4 does (as given, the collector sat at 11.09 V from 5 V); MJC
/// 1.5 is used as given as LTspice does (fastspice limited it to 0.999: 1.900 V vs 0.915 V);
/// MJC 1 and 1.001 as given.
#[test]
fn bjt_parameter_limits() {
    let (w, _) = run(&deck("model_limits_bjt"));
    let col = |n: &str| &w.waves.data[wcol(&w, n)];
    for (a, b) in col("v(c1)").iter().zip(col("v(c2)")) {
        assert_close("vaf/var < 0 vs no Early effect", *a, *b, 1e-9, 1e-12);
    }
    assert_close("v(c2)", col("v(c2)")[0], 0.0346229, 1e-4, 0.0);
    assert_close(
        "v(c3) at 30 ns, MJC=1.5",
        at(&w, "v(c3)", 30e-9),
        0.91495,
        5e-3,
        0.0,
    );
    // MJC = 1 and 1.001 (no limit; the charge law's well-conditioned form
    // near 1, the exact logarithmic law at 1; the 0.999 limit gave 1.90019 for both)
    assert_close(
        "v(c4) at 30 ns, MJC=1",
        at(&w, "v(c4)", 30e-9),
        1.89806,
        1e-3,
        0.0,
    );
    assert_close(
        "v(c5) at 30 ns, MJC=1.001",
        at(&w, "v(c5)", 30e-9),
        1.89494,
        1e-3,
        0.0,
    );
}

/// Floating DC components (probes `core/float_*`): LTspice keeps the
/// 1e-12 S shunt in the transient (a 1 pA injection lifts the island to 1 V; a capacitor-coupled
/// node discharges through it) and writes one warning line per component. A resistor-only
/// island used to fail with "Timestep too small at t=0" (singular transient matrix).
#[test]
fn floating_islands_keep_the_shunt_in_the_transient() {
    let warn = |name: &str| {
        plan(&deck(name), &PlanOptions::default())
            .unwrap()
            .floating_warnings()
            .to_vec()
    };
    let end = |w: &FlaggedWaveforms, n: &str| *w.waves.data[wcol(w, n)].last().unwrap();
    // R-only island: the rest of the circuit as if it were not there, the island at 0 V
    assert_eq!(warn("float_r"), vec!["WARNING: Node Y is floating."]);
    let (w, _) = run(&deck("float_r"));
    assert_eq!(*w.waves.scale.last().unwrap(), 1e-3);
    for n in ["v(a)", "v(x)", "v(y)"] {
        assert_eq!(
            end(&w, n),
            fixture("float_r").rows.last().unwrap()[fixture("float_r").col(n)]
        );
    }
    // a current source across the island (LTspice: an ERROR line, but it runs): the shunt
    // fixes the common mode
    assert_eq!(
        warn("float_r_isrc"),
        vec!["ERROR: Node Y is floating and connected to current source I1"]
    );
    let (w, _) = run(&deck("float_r_isrc"));
    assert_eq!((end(&w, "v(x)"), end(&w, "v(y)")), (-1.0, 0.0));
    // 1 pA into the island without return: V = 1 pA / 1e-12 S in the transient too (LTspice
    // 1 + 2.8e-8 V, ours 1 + 5e-9 V: both within the Newton tolerance of the 1 V node)
    let (w, _) = run(&deck("float_r_inject"));
    let lt = fixture("float_r_inject");
    for n in ["v(x)", "v(y)"] {
        assert_close(n, end(&w, n), lt.rows.last().unwrap()[lt.col(n)], 1e-7, 0.0);
    }
    // with `uic` (no OP) LTspice keeps the shunt and the warning too
    let (w, _) = run(&deck("float_r_uic0"));
    assert_eq!((end(&w, "v(x)"), end(&w, "v(y)")), (0.0, 0.0));
    let (w, _) = run(&deck("float_r_uic"));
    assert_close("uic v(x)", end(&w, "v(x)"), 1.0000000282819321, 1e-7, 0.0);
    // current outputs that do not depend on their own terminals do not tie the island down:
    // the shunt carries their current (G1 1 mA: -1e9 V), LTspice's ERROR line names them
    assert_eq!(
        warn("float_gb"),
        vec![
            "ERROR: Node Y is floating and connected to current source G1",
            "ERROR: Node Z is floating and connected to current source B1",
            "ERROR: Node Q is floating and connected to current source F1",
        ]
    );
    // ... except through a B I= source's Rpar (with and without NoJacob); a plain one does not
    assert_eq!(
        warn("float_brpar"),
        vec!["ERROR: Node W is floating and connected to current source B3"]
    );
    let (w, _) = run(&deck("float_gb"));
    let lt = fixture("float_gb");
    for n in ["v(x)", "v(w)", "v(q)"] {
        assert_close(n, end(&w, n), lt.rows.last().unwrap()[lt.col(n)], 1e-7, 0.0);
    }
    // a capacitor with IC= ties the island down (LTspice: no warning for Y), a plain one does
    // not, nor does a B current that reads its own terminal
    for d in ["float_cic", "float_cic_uic"] {
        assert_eq!(
            warn(d),
            vec![
                "WARNING: Node Z is floating.",
                "ERROR: Node Q is floating and connected to current source B4",
            ],
            "{d}"
        );
        let (w, _) = run(&deck(d));
        assert_eq!(*w.waves.scale.last().unwrap(), 1e-3, "{d}");
    }
    // a voltage source inside the island
    let (w, _) = run(&deck("float_vsrc"));
    assert_eq!((end(&w, "v(x)"), end(&w, "v(y)")), (1.0, 0.0));
    // capacitor-coupled island: discharges through the shunt (LTspice i(C3) = 1e-12 A)
    assert_eq!(warn("float_r3"), vec!["WARNING: Node Z is floating."]);
    let (w, _) = run(&deck("float_r3"));
    let lt = fixture("float_r3");
    for t in [0.5e-3, 1e-3] {
        assert_close(
            "float_r3 v(z)",
            at(&w, "v(z)", t),
            lt.at("v(z)", t, 0.0),
            1e-9,
            1e-12,
        );
    }
}

#[test]
fn cshunt_adds_a_capacitor_at_every_node() {
    let c = deck("cshunt");
    let p = plan(&c, &PlanOptions::default()).unwrap();
    let st = p.stats();
    assert_eq!(st.cshunt, 4, "a, b, d, e (and no branch unknowns)");
    let (w, s) = run(&c);
    let lt = fixture("cshunt");
    for t in [12e-6, 15e-6, 20e-6, 40e-6, 100e-6] {
        for col in ["v(b)", "v(e)"] {
            assert_close(
                &format!("cshunt {col} at {t:e}"),
                at(&w, col, t),
                lt.at(col, t, 0.0),
                2e-3,
                2e-4,
            );
        }
    }
    println!("cshunt: {} points, {} rejected", s.points, s.rejected);
}

#[test]
fn startup_ramps_dc_sources() {
    let (w, _) = run(&deck("startup_rc"));
    let lt = fixture("startup_rc");
    // OP with every DC source at 0
    for col in ["v(a)", "v(b)", "v(c)"] {
        assert_eq!(w.waves.data[wcol(&w, col)][0], 0.0, "{col} at t=0");
    }
    for t in [5e-6, 10e-6, 20e-6, 30e-6, 55e-6] {
        for col in ["v(a)", "v(b)", "v(c)", "v(d)"] {
            assert_close(
                &format!("startup {col} at {t:e}"),
                at(&w, col, t),
                lt.at(col, t, 0.0),
                1e-3,
                1e-6,
            );
        }
    }
}

#[test]
fn tstart_row_lies_exactly_on_tstart() {
    let (w, s) = run(&deck("tstart"));
    let lt = fixture("tstart");
    // fs-front reads `1.05m` as 1.05 * 1e-3 (not the double nearest 1.05e-3)
    let tstart = w.meta.tstart;
    assert_close("tstart", tstart, 1.05e-3, 1e-15, 0.0);
    assert_eq!(w.waves.scale[0], tstart, "first row exactly at tstart");
    assert!(w.flags[0].breakpoint, "the tstart row is a breakpoint row");
    // LTspice stores time - tstart
    assert_eq!(lt.rows[0][0], 0.0);
    for col in ["v(in)", "v(out)"] {
        assert_close(col, w.waves.data[wcol(&w, col)][0], lt.at0(col), 1e-6, 1e-9);
    }
    for t in [1.5e-3, 2e-3, 2.9e-3] {
        assert_close(
            "tstart v(out)",
            at(&w, "v(out)", t),
            lt.at("v(out)", t, tstart),
            1e-3,
            1e-6,
        );
    }
    // same stepping class as the run without tstart before tstart; rows only after it
    assert!(w.waves.scale.iter().all(|&t| t >= tstart));
    assert!(s.rows < s.points);
}

#[test]
fn row_flags_and_metadata() {
    let (w, _) = run(&deck("cshunt"));
    // the OP row and every PULSE corner (10u, 10u+1n, ...) are breakpoint rows; tstop too
    assert!(w.flags[0].breakpoint);
    assert!(w.flags.last().unwrap().breakpoint);
    let corners = [10e-6, 10e-6 + 1e-9];
    for t in corners {
        // the nearest row (LTspice's corner rules may put a point a few 1e-17 s before the
        // corner and land on it with the remainder)
        let k = (0..w.waves.scale.len())
            .min_by(|&a, &b| {
                let (da, db) = ((w.waves.scale[a] - t).abs(), (w.waves.scale[b] - t).abs());
                da.partial_cmp(&db).unwrap()
            })
            .filter(|&k| (w.waves.scale[k] - t).abs() <= 1e-15)
            .unwrap_or_else(|| panic!("no row at the corner {t:e}"));
        assert!(w.flags[k].breakpoint, "row at {t:e} flagged");
    }
    let n_bk = w.flags.iter().filter(|f| f.breakpoint).count();
    assert!(
        n_bk < w.flags.len() / 4,
        "{n_bk} of {} rows flagged",
        w.flags.len()
    );
    // V-source terminal nodes: a (V1), d (E1 is not an independent source)
    assert_eq!(w.meta.vsource_nodes, vec!["a".to_string()]);
    let plain: Vec<&str> = w
        .waves
        .columns
        .iter()
        .zip(&w.meta.plain_columns)
        .filter(|(_, p)| **p)
        .map(|(c, _)| c.as_str())
        .collect();
    assert_eq!(plain, vec!["V(a)"]);
}

/// G7 (ROBUST-FINDINGS C1): roundoff-limited Newton on a floating island behind a
/// large C/h. Without G7 Newton cannot meet vntol on the island at sub-ps steps (the residual
/// roundoff of the history current moves the island by ~1e-2 V); with G7 the attainable
/// precision is accepted. Diagnostic comparison only: the G7-off run is not the spec.
#[test]
fn g7_accepts_roundoff_limited_islands() {
    // the deck with the Newton-fail step ceiling (`fs_nfcap=6`; off by
    // default since), and the deck without it and without the G6 Newton-limited crawl
    // rescue (`fs_ncrawl=0`), which otherwise carries the G7-off run past the falling edge
    let base = deck("g7_island");
    let mut c = base.clone();
    c.options.other.push(fs_ir::Param {
        key: "fs_nfcap".into(),
        value: fs_ir::Value::Num(6.0),
    });
    let mut c0 = base;
    c0.options.other.push(fs_ir::Param {
        key: "fs_ncrawl".into(),
        value: fs_ir::Value::Num(0.0),
    });
    // The default G23/G24 rescue of round-off-scale steps changes the G7-off path; the
    // mechanism run below pins both off (the default's result is asserted separately)
    let c0_default = c0.clone();
    for key in ["fs_g23", "fs_g24"] {
        c0.options.other.push(fs_ir::Param {
            key: key.into(),
            value: fs_ir::Value::Num(0.0),
        });
    }
    // FSSPEC-1, pinned: the G7-off failure below is FSSPEC-1's (FSSPEC-2's S1/S2 change the
    // Newton path; the default since 2026-10-09)
    let pl = |c: &fs_ir::Circuit| {
        plan(
            c,
            &PlanOptions {
                spec: fs_spec::SpecVersion::Fs1,
                ..Default::default()
            },
        )
        .unwrap()
    };
    let (p, p0, pd) = (pl(&c), pl(&c0), pl(&c0_default));
    let mut res = Vec::new();
    // G7 on; G7 off with the Newton-fail ceiling; G7 off without it, G23 and G24; G7 off
    // without the ceiling, G23 and G24 on (their default)
    // (the last run takes ~6M points: tier T0 only, not the T0/T1/T2 check)
    for (on, p, tier) in [
        (true, &p, ExecTier::Check),
        (false, &p, ExecTier::Check),
        (false, &p0, ExecTier::Check),
        (false, &pd, ExecTier::T0),
    ] {
        let mut sim = Sim::new(p).unwrap();
        sim.set_g7(on);
        let mut w = FlaggedWaveforms::default();
        let r = sim.run_tran(tier, &mut w);
        match &r {
            Ok(s) => println!(
                "G7 {on}: points {} rejected {} (newton {}) iterations {} g7 {} g6 {} g23 {} g24 {} final {:e}",
                s.points,
                s.rejected,
                s.rejected_newton,
                s.iterations,
                s.guards.g7,
                s.guards.g6_entries,
                s.guards.g23_rejects,
                s.guards.g24_retries,
                s.final_time
            ),
            Err(e) => println!("G7 {on}: {e}"),
        }
        res.push(r);
    }
    let on = res[0].as_ref().expect("G7 on completes");
    assert!(on.guards.g7 > 0, "G7 fired");
    // One failure is the price of the shorter first step after the 1 us corner: it has no
    // solution on the island, the restart of before has one, and no Def Con is needed.
    assert!(on.rejected_newton <= 1, "Newton failures with G7");
    assert_eq!(on.guards.g6_entries, 0, "no Def Con with G7");
    // Without G7 Newton fails on the island. The Newton-fail step ceiling (fs_nfcap) keeps the
    // regrowth out of the failing steps, so the run completes, at the cost of Newton failures
    // that G7 avoids; without the ceiling as well it dies at the falling edge.
    let off = res[1].as_ref().expect("G7 off completes under fs_nfcap");
    assert!(
        off.rejected_newton > 0,
        "G7 off: Newton fails on the island"
    );
    assert!(
        matches!(res[2], Err(fs_core::SimError::RescueBudget { .. })),
        "without G7 and fs_nfcap the run dies at the falling edge"
    );
    // the default since then: G23 rejects the unresolved round-off-scale island points
    // and its Def Con raises (G24 retries the floor first) carry the G7-off run past the edge,
    // at a Newton-failure cost far above the fs_nfcap run: G7 stays the mechanism that avoids
    // the failures
    let dflt = res[3]
        .as_ref()
        .expect("without G7 and fs_nfcap, G23/G24 on: completes");
    assert!(dflt.guards.g23_rejects > 0, "G23 fired");
    assert!(
        dflt.rejected_newton > 100 * off.rejected_newton,
        "G7 off, default: {} Newton failures (fs_nfcap run {})",
        dflt.rejected_newton,
        off.rejected_newton
    );
    // G7 never fires on the ordinary probe decks
    for name in ["ic_hold", "caponly", "cshunt", "startup_rc", "tstart"] {
        let (_, s) = run(&deck(name));
        assert_eq!(s.guards.g7, 0, "{name}");
    }
}

/// A G6 Def Con raise clears the `fs_nfcap` ceiling. Kept across the
/// raise, the ceiling (0.3 h of a failure near hmin) pulled each following normal step back
/// below hmin: fail, raise, an uncontrolled point, until the rescue budget ended the run. Since
/// the deck (`nfcap_defcon`) needs no forced step any more (it failed on the rounding
/// of a junction charge); `nfcap_raise` has an edge without a solution.
#[test]
fn nfcap_ceiling_cleared_by_defcon_raise() {
    let (_, s) = run(&deck("nfcap_defcon"));
    assert_eq!((s.newton_failures, s.guards.g6_raises), (0, 0));
    let p = plan(&deck("nfcap_raise"), &PlanOptions::default()).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap();
    sim.set_step_trace(true);
    let s = sim
        .run_tran(ExecTier::T1, &mut FlaggedWaveforms::default())
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(s.newton_failures > 0, "the switch edge fails Newton");
    assert!(s.guards.g6_raises > 0, "and raises Def Con");
    assert!(
        s.guards.g6_uncontrolled <= 4,
        "uncontrolled points {} (one per raise interval, not one per step)",
        s.guards.g6_uncontrolled
    );
    // the steps before the raise are near hmin (1e-18 s), with the ceiling those after it too
    let raise = s.step_trace.iter().position(|r| r.lim & 64 != 0).unwrap();
    assert!(s.step_trace[raise - 1].h < 1e-15);
    for r in &s.step_trace[raise + 1..] {
        assert!(r.h > 1e-12, "step {:e} at {:e} after the raise", r.h, r.t);
    }
}
