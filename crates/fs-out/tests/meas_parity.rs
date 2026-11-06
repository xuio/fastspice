//! `.meas` expression semantics vs LTspice 17.2.4 on the probe decks
//! `tests/decks/front/parity/{var_tran,mw_*,syn_m_*,shd_*,mp_*}.net` (logs in
//! `tests/fixtures/ltspice/front/parity/`, values quoted below). The waveforms of those decks
//! are constants (`V(z)` = 0, `V(one)` = 1, `V(n)` = -1), so they are rebuilt here exactly.

use fs_ir::output::Waveforms;
use fs_out::meas::{FailReason, MeasEnv, Num, ParamDef, Plots, Stop, evaluate, parse_meas};
use fs_out::{AnalysisKind, Plot};

fn plot() -> Plot {
    let scale: Vec<f64> = (0..=10).map(|k| k as f64 * 1e-7).collect();
    let n = scale.len();
    let w = Waveforms {
        analysis: "tran".into(),
        columns: vec!["V(z)".into(), "V(one)".into(), "V(n)".into()],
        scale,
        data: vec![vec![0.0; n], vec![1.0; n], vec![-1.0; n]],
    };
    Plot::from_waveforms(AnalysisKind::Tran, "time", &w, 0.0).unwrap()
}

/// Measure `cards` (`.meas tran ...` lines) and return each value (Err(true) = FAIL).
fn measure(cards: &[&str], env: &MeasEnv) -> Vec<Result<f64, bool>> {
    let specs: Vec<_> = cards
        .iter()
        .map(|c| parse_meas(c, AnalysisKind::Tran).unwrap())
        .collect();
    let p = plot();
    let plots = Plots {
        tran: Some(&p),
        ..Plots::default()
    };
    evaluate(&specs, plots, env)
        .into_iter()
        .map(|r| match r.value {
            Ok(Num::R(v)) => Ok(v),
            Ok(Num::C(_)) => panic!("complex"),
            Err(Stop::Fail(_)) => Err(true),
            Err(Stop::Error(e)) => panic!("{}: error {e}", r.name),
        })
        .collect()
}

fn same(got: Result<f64, bool>, want: Result<f64, bool>) -> bool {
    match (got, want) {
        (Ok(a), Ok(b)) => a == b || (a.is_nan() && b.is_nan()),
        (a, b) => a == b,
    }
}

fn check(cases: &[(&str, Result<f64, bool>)], env: &MeasEnv) {
    let cards: Vec<String> = cases
        .iter()
        .enumerate()
        .map(|(i, (c, _))| format!(".meas tran m{i} {c}"))
        .collect();
    let refs: Vec<&str> = cards.iter().map(|s| s.as_str()).collect();
    let got = measure(&refs, env);
    for ((c, want), g) in cases.iter().zip(got) {
        assert!(same(g, *want), "{c}: got {g:?}, LTspice {want:?}");
    }
}

const NAN: f64 = f64::NAN;
const INF: f64 = f64::INFINITY;

#[test]
fn waveform_division_and_overflow_saturate_at_1e308() {
    // var_tran.log, mw_*.log
    check(
        &[
            ("find 1/V(z) at=0.5u", Ok(1e308)),
            ("find V(n)/V(z) at=0.5u", Ok(-1e308)),
            ("find V(z)/V(z) at=0.5u", Ok(0.0)),
            ("param 1/V(z)", Ok(1e308)),
            ("find exp(1000*V(one)) at=0.5u", Ok(1e308)),
            ("find log(V(z)) at=0.5u", Ok(-1e308)),
            ("find sqrt(-V(one)) at=0.5u", Ok(NAN)),
            ("find V(one)*1e300*1e300 at=0.5u", Ok(1e308)),
            ("find -1/V(z) at=0.5u", Ok(-1e308)),
            ("find V(z)/V(z)*5 at=0.5u", Ok(0.0)),
            ("find (V(z)+0)/V(z)+1 at=0.5u", Ok(1.0)),
            ("find V(one)*1e300 at=0.5u", Ok(1e300)),
            ("find (-V(one))**0.5 at=0.5u", Ok(NAN)),
            ("max 1/V(z)", Ok(1e308)),
            // scalars keep IEEE: param 1e300*1e300 = inf, 0/0+1 = nan
            ("param 1e300*1e300", Ok(INF)),
            ("param 0/0+1", Ok(NAN)),
        ],
        &MeasEnv::default(),
    );
    // var_tran.log: q1..q3 divide measurement results (scalars): inf, -inf, nan
    let got = measure(
        &[
            ".meas tran mz find V(z) at=0.5u",
            ".meas tran q1 param 1/mz",
            ".meas tran q2 param -1/mz",
            ".meas tran q3 param mz/mz",
        ],
        &MeasEnv::default(),
    );
    assert_eq!(got[1], Ok(INF));
    assert_eq!(got[2], Ok(-INF));
    assert!(got[3].unwrap().is_nan());
}

#[test]
fn syntax_like_ltspice() {
    // syn_m_*.log: `&&`, `||`, `!=` FAIL; the expression ends at `?`
    check(
        &[
            ("param 1&1", Ok(1.0)),
            ("param 1&&1", Err(true)),
            ("param 0||1", Err(true)),
            ("param pi!=3", Err(true)),
            ("param 2!=3", Err(true)),
            ("param 1?2:3", Ok(1.0)),
            ("param 0.3>0.5?2:3+10", Ok(0.0)),
        ],
        &MeasEnv::default(),
    );
    let s = parse_meas(".meas tran mq param 1?2:3", AnalysisKind::Tran).unwrap();
    assert_eq!(s.expr.as_deref(), Some("1"), "LTspice prints `mq: 1=1`");
    let _ = FailReason::NoCrossing;
}

#[test]
fn builtin_constants_shadow_params() {
    // shd_*.log: .param e/k/pi/q/temp=5: .meas prints e=2.71828, k=1.38065e-23, pi=3.14159,
    // q=1.60218e-19, temp=5
    let mut env = MeasEnv::default();
    for k in ["e", "k", "pi", "q", "temp"] {
        env.params.push((k.into(), ParamDef::Value(5.0)));
    }
    check(
        &[
            ("param e", Ok(std::f64::consts::E)),
            ("param k", Ok(1.3806503e-23)),
            ("param pi", Ok(std::f64::consts::PI)),
            ("param q", Ok(1.60217646e-19)),
            ("param temp", Ok(5.0)),
        ],
        &env,
    );
}

#[test]
fn param_axis_is_the_last_point() {
    // shd_time.log: .param time=5, `.meas tran mp param time` prints time=1e-06 (the stop time)
    let mut env = MeasEnv::default();
    env.params.push(("time".into(), ParamDef::Value(5.0)));
    let end = 10.0 * 1e-7;
    check(
        &[
            ("param time", Ok(end)),
            ("param 2*time+1", Ok(2.0 * end + 1.0)),
        ],
        &env,
    );
}

#[test]
fn deck_params_and_funcs() {
    // mp_step.log, step 2 (a=2): b=6, f(2)=10, a=2, b+m1 = 12
    let mut env = MeasEnv::default();
    env.params.push(("a".into(), ParamDef::Value(2.0)));
    env.params.push(("b".into(), ParamDef::Value(6.0)));
    env.funcs
        .push(("f".into(), vec!["x".into()], "x*a+b".into()));
    let got = measure(
        &[
            ".meas tran m1 param b",
            ".meas tran m2 param f(2)",
            ".meas tran m3 param a",
            ".meas tran m5 param b+m1",
        ],
        &env,
    );
    assert_eq!(got, vec![Ok(6.0), Ok(10.0), Ok(2.0), Ok(12.0)]);
}

#[test]
fn numdgt_threshold() {
    // ndg_*.log / .raw flags: double raw and double .meas from numdgt=7 on
    use fs_out::post::numdgt_double;
    for v in [0.0, 1.0, 6.0, 6.5, 6.9, -7.0] {
        assert!(!numdgt_double(Some(v)), "{v}");
    }
    for v in [7.0, 8.0, 15.0, 16.0, 20.0, 100.0] {
        assert!(numdgt_double(Some(v)), "{v}");
    }
    assert!(!numdgt_double(None));
}
