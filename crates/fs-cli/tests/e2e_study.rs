//! Many runs of one deck with changed values (fs-cli `study`): a run is the deck with
//! the values typed in, bit for bit; the order, the number of jobs and the kind of worker change
//! nothing; a run that fails or a killed worker does not stop the others.

mod common;

use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use fs_cli::job::{Control, JobError, JobRequest, Opts, run_job};
use fs_cli::steppool::{Conn, Local, Transport};
use fs_cli::study::{
    Goal, RUN_WORKER_FLAG, RunResult, RunSpec, Status, Study, StudyError, StudyOptions,
};
use fs_front::vary::{Op, Override};
use fs_out::meas::eval::Num;
use fs_out::post::MeasPrecision;

const DECK: &str = "* study
.param Vs=5 Rx={Vs*300} lim=2
V1 vcc 0 {Vs}
V2 s 0 SIN(0 10m 100k)
R1 vcc b 47k
R2 b 0 {Rx*8}
C1 s b 100n Rser=10
R3 vcc c 2.2k tc=1m
R4 e 0 470
Q1 c b e qm
Q2 vcc c o qm
R5 o 0 1k
X1 o f blk
L1 f g 10u Rser=0.1
C2 g 0 1n
.model qm NPN(BF=150 IS=1e-14 VAF=80 CJC=2p TF=0.3n)
.subckt blk a b
R3 a b 50
D1 b 0 dm
.model dm D(IS=1e-14 N=1.05)
.ends
.temp 27
.tran 0 30u 0 50n
.meas tran vmax max V(g)
.meas tran area integ V(c)*V(o)
.meas tran rms rms I(L1)
.meas tran x param {lim*Vs}
.meas tran late find V(o) when time=29.9u
.meas tran never when V(g)=99
.end
";

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-study-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn deck(&self, name: &str, text: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, text).unwrap();
        p
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn opts() -> Opts {
    Opts {
        meas_precision: Some(MeasPrecision::Double),
        ..Opts::default()
    }
}

fn study(d: &Dir, deck: &str, f: impl FnOnce(&mut StudyOptions)) -> Result<Study, StudyError> {
    let mut o = StudyOptions::new(opts());
    f(&mut o);
    Study::open(&d.deck("a.cir", deck), o, None)
}

fn run(index: u64, ovs: &[(&str, Op)]) -> RunSpec {
    RunSpec {
        index,
        overrides: (ovs.iter())
            .map(|(t, op)| Override {
                target: t.to_string(),
                op: *op,
            })
            .collect(),
        point: None,
    }
}

fn batch(s: &Study, specs: &[RunSpec]) -> Vec<RunResult> {
    let mut out = Vec::new();
    s.run_batch(specs, None, |r| {
        out.push(r);
        ControlFlow::Continue(())
    })
    .unwrap_or_else(|e| panic!("{}", e.message()));
    out
}

/// Every value of every point as bits.
fn bits(r: &RunResult) -> Vec<(String, Option<u64>)> {
    (r.points.iter().flat_map(|p| &p.values))
        .map(|(n, v)| {
            let v = v.as_ref().ok().map(|v| match v {
                Num::R(x) => x.to_bits(),
                Num::C(z) => z.re.to_bits() ^ z.im.to_bits().rotate_left(1),
            });
            (n.clone(), v)
        })
        .collect()
}

/// One run with files: the `.raw` and `.log` of the deck with the values typed in, and the result
/// of the batch. A failed run leaves no file, not even an old one.
#[test]
fn a_full_run_writes_the_files_of_the_typed_deck() {
    let d = Dir::new("full");
    let (step, one) = (".step param q list 1 2\n.end", ".end");
    for (tail, point) in [(one, None), (step, None), (step, Some(1))] {
        let deck = DECK.replace(".end\n", &format!("{tail}\n"));
        let s = study(&d, &deck, |_| {}).unwrap();
        let mut spec = run(3, &[("R1", Op::Set(51e3)), ("x1.r3", Op::Set(60.0))]);
        spec.point = point;
        let (raw, log) = (d.0.join("o.raw"), d.0.join("o.log"));
        let r = s.full(&spec, Some(&raw), Some(&log), None).unwrap();
        assert_eq!(r.status, Status::Ok, "{}", r.reason);
        assert_eq!(bits(&r), bits(&batch(&s, std::slice::from_ref(&spec))[0]));
        let typed = deck.replace(" 47k", " 51000").replace("b 50\n", "b 60\n");
        let typed = match point {
            Some(_) => continue,
            None => d.deck("a.cir", &typed),
        };
        let want = d.0.join("w.raw");
        let req = JobRequest {
            raw: Some(want.clone()),
            log: true,
            ..JobRequest::default()
        };
        let j = run_job(&typed, &opts(), &req, Control::default()).unwrap();
        let read = |p: &PathBuf| common::mask_date(std::fs::read(p).unwrap());
        assert!(read(&raw) == read(&want), ".raw differs");
        let lines = |t: &str| -> Vec<String> {
            (t.lines()
                .filter(|l| !l.contains("elapsed") && !l.starts_with("Start Time")))
            .map(str::to_string)
            .collect()
        };
        let got = fs_out::log::decode_log(&std::fs::read(&log).unwrap());
        assert_eq!(lines(&got), lines(&j.log.unwrap()));
        let deck = d.deck("a.cir", &deck);
        let e = s.full(&spec, Some(&deck), None, None).unwrap_err();
        assert!(e.message().contains("is the input deck"), "{}", e.message());
        let mut o = StudyOptions::new(opts());
        o.max_steps = Some(5);
        let s = Study::open(&deck, o, None).unwrap();
        let r = s.full(&spec, Some(&raw), Some(&log), None).unwrap();
        assert_eq!(r.status, Status::Stopped);
        assert!(!raw.exists() && !log.exists());
    }
}

/// A goal in dB on a card that gives dB itself reads the value of the card.
#[test]
fn a_goal_in_db_takes_the_db_once() {
    let d = Dir::new("db");
    let deck = "* db\nV1 a 0 AC 1\nR1 a b 9k\nR2 b 0 1k\n.ac list 1k\n\
                .meas ac v find V(b) at 1k\n.meas ac g find db(V(b)) at 1k\n\
                .meas ac h param g-3\n.end\n";
    let goal = |name: &str, at: f64| Goal {
        name: name.into(),
        min: Some(at - 0.01),
        max: Some(at + 0.01),
        ..Goal::default()
    };
    let s = study(&d, deck, |o| {
        o.goals = vec![goal("v", -20.0), goal("g", -20.0), goal("h", -23.0)];
    })
    .unwrap();
    let r = batch(&s, &[run(0, &[]), run(1, &[("R2", Op::Set(900.0))])]);
    assert_eq!(r[0].status, Status::Ok, "{}", r[0].reason);
    assert_eq!(r[1].status, Status::Limit, "{}", r[1].reason);
}

/// The deck `text` on its own.
fn alone(d: &Dir, text: &str) -> Vec<(String, Option<u64>)> {
    let p = d.deck("typed.cir", text);
    let j = run_job(&p, &opts(), &JobRequest::default(), Control::default())
        .unwrap_or_else(|e| panic!("{}", e.message()));
    (j.steps.iter().flat_map(|s| &s.meas))
        .map(|m| {
            let v = m.value.as_ref().ok().map(|v| match v {
                Num::R(x) => x.to_bits(),
                Num::C(z) => z.re.to_bits() ^ z.im.to_bits().rotate_left(1),
            });
            (m.name.clone(), v)
        })
        .collect()
}

#[test]
fn run_k_is_the_deck_with_the_values_typed_in() {
    let d = Dir::new("typed");
    let own_sub =
        ".subckt blk1 a b\nR3 a b 55\nD1 b 0 dm\n.model dm D(IS=1e-14 N=1.05)\n.ends\n.temp 27";
    type Case<'a> = (Vec<(&'a str, Op)>, Vec<(&'a str, String)>);
    let t15 = |v: f64| format!("{v:.14e}");
    let cases: Vec<Case> = vec![
        (
            vec![("R3", Op::Scale(1.0373))],
            vec![("2.2k", t15(2.2e3 * 1.0373))],
        ),
        (
            vec![("C2", Op::Scale(0.913))],
            vec![("g 0 1n", format!("g 0 {}", t15(1e-9 * 0.913)))],
        ),
        (
            vec![("L1", Op::Set(1.7e-5))],
            vec![("10u Rser", "17u Rser".into())],
        ),
        (
            vec![("qm(BF)", Op::Scale(0.7))],
            vec![("BF=150", "BF=105".into())],
        ),
        (
            vec![("Q2(BF)", Op::Set(61.0))],
            vec![
                ("Q2 vcc c o qm", "Q2 vcc c o qn".into()),
                (
                    ".temp",
                    ".model qn NPN(BF=61 IS=1e-14 VAF=80 CJC=2p TF=0.3n)\n.temp".into(),
                ),
            ],
        ),
        // R2 follows, and so does the .meas that reads the parameters
        (
            vec![("Vs", Op::Add(0.35))],
            vec![("Vs=5", "Vs=5.35".into())],
        ),
        (
            vec![("temp", Op::Set(-40.0))],
            vec![(".temp 27", ".temp -40".into())],
        ),
        (
            vec![("x1.r3", Op::Scale(1.1))],
            vec![
                ("X1 o f blk", "X1 o f blk1".into()),
                (".temp 27", own_sub.into()),
            ],
        ),
        (
            vec![("R*", Op::Scale(1.01)), ("R4", Op::Set(500.0))],
            vec![
                ("47k", t15(47e3 * 1.01)),
                ("{Rx*8}", t15(12000.0 * 1.01)),
                ("2.2k", t15(2.2e3 * 1.01)),
                ("470\n", "500\n".into()),
                ("o 0 1k", "o 0 1010".into()),
            ],
        ),
    ];
    let s = study(&d, DECK, |o| o.jobs = 3).unwrap_or_else(|e| panic!("{}", e.message()));
    let mut specs = vec![run(100, &[])];
    for (i, (o, _)) in cases.iter().enumerate() {
        specs.push(run(i as u64, o));
    }
    let got = batch(&s, &specs);
    assert_eq!(bits(&got[0]), alone(&d, DECK));
    assert_eq!(got[0].index, 100);
    let mut all = std::collections::HashSet::new();
    for ((ovs, edits), r) in cases.iter().zip(&got[1..]) {
        assert_eq!(r.status, Status::Ok, "{ovs:?}: {}", r.reason);
        let mut text = DECK.to_string();
        for (a, b) in edits {
            assert_eq!(text.matches(a).count(), 1, "{a}");
            text = text.replace(a, b);
        }
        assert_eq!(bits(r), alone(&d, &text), "{ovs:?}");
        assert!(all.insert(bits(r)), "{ovs:?} changed nothing");
        assert_eq!(
            r.applied.len(),
            if ovs.len() == 2 { 5 } else { 1 },
            "{ovs:?}"
        );
    }
    // the value a run computes from a parameter is the run's own
    assert_eq!(
        got[6].points[0].values[3],
        ("x".into(), Ok(Num::R(2.0 * 5.35)))
    );
}

#[test]
fn a_stepped_deck_gives_every_point_and_its_own_parameter_values() {
    let d = Dir::new("step");
    let deck = DECK.replace(".temp 27", ".step param lim 1 3 1");
    let s = study(&d, &deck, |o| o.jobs = 2).unwrap_or_else(|e| panic!("{}", e.message()));
    let mut one = run(1, &[("R3", Op::Set(2000.0))]);
    one.point = Some(2);
    let got = batch(&s, &[run(0, &[("R3", Op::Set(2000.0))]), one]);
    let typed = alone(&d, &deck.replace("2.2k", "2000"));
    assert_eq!(bits(&got[0]), typed);
    assert_eq!(got[0].points.len(), 3);
    assert_eq!(got[0].points[1].step, vec![("lim".to_string(), 2.0)]);
    // one point alone is a run of its own (`.meas x` reads the stepped parameter: 3 * 5)
    assert_eq!(got[1].points.len(), 1);
    assert_eq!(got[1].points[0].step, vec![("lim".to_string(), 3.0)]);
    assert_eq!(got[1].points[0].values[3], ("x".into(), Ok(Num::R(15.0))));
    // what the deck steps cannot be changed
    let e = s.run_batch(&[run(0, &[("lim", Op::Set(1.0))])], None, |_| {
        ControlFlow::Continue(())
    });
    assert!(e.expect_err("stepped").message().contains("already swept"));
}

/// A deck whose operating point or time step fails for some values: `k` = 0 divides by zero.
const FAILS: &str = "* fails
.param k=1
V1 a 0 1
R1 a b 1k
C1 b 0 1n
.ic V(b)=0
B1 b 0 I=if(time>2u, 1/{k}*exp(1000*{1-abs(k)}), 0)*1u
.tran 5u
.meas tran v find V(b) at 1u
.meas tran w when V(b)=0.3
.end
";

#[test]
fn failures_goals_and_limits_have_a_status_and_stop_nothing() {
    let d = Dir::new("fail");
    let s = study(&d, FAILS, |o| {
        o.jobs = 3;
        o.max_steps = Some(5000);
        o.goals = vec![Goal {
            name: "V".into(),
            max: Some(0.7),
            ..Goal::default()
        }];
    })
    .unwrap_or_else(|e| panic!("{}", e.message()));
    let specs = [
        run(0, &[]),
        run(1, &[("R1", Op::Set(100.0))]),
        run(2, &[("k", Op::Set(0.0))]),
        run(3, &[("C1", Op::Set(1e-12)), ("V1", Op::Set(0.5))]),
    ];
    let got = batch(&s, &specs);
    let st: Vec<(u64, Status)> = got.iter().map(|r| (r.index, r.status)).collect();
    assert_eq!(st[0], (0, Status::Ok), "{}", got[0].reason);
    assert_eq!(st[1], (1, Status::Limit), "{}", got[1].reason);
    assert!(got[1].reason.contains("above 0.7"), "{}", got[1].reason);
    assert_eq!(st[2], (2, Status::Failed), "{:?}", got[2]);
    assert!(!got[2].reason.is_empty());
    assert_eq!(st[3], (3, Status::Ok), "{}", got[3].reason);
    // the same limit ends every machine's run at the same step
    let few =
        study(&d, FAILS, |o| o.max_steps = Some(40)).unwrap_or_else(|e| panic!("{}", e.message()));
    let r = &batch(&few, &specs[..1])[0];
    assert_eq!((r.status, r.steps), (Status::Stopped, 40), "{}", r.reason);
    // exactly enough is not too few
    let n = got[0].steps;
    let enough =
        study(&d, FAILS, |o| o.max_steps = Some(n)).unwrap_or_else(|e| panic!("{}", e.message()));
    assert_eq!(batch(&enough, &specs[..1])[0].status, Status::Ok);
    // a goal whose .meas has no value
    let miss = study(&d, FAILS, |o| {
        o.goals = vec![Goal {
            name: "w".into(),
            ..Goal::default()
        }];
    })
    .unwrap_or_else(|e| panic!("{}", e.message()));
    let r = &batch(&miss, &[run(0, &[("V1", Op::Set(0.1))])])[0];
    assert_eq!(r.status, Status::Missing);
    assert!(r.reason.contains("never met"), "{}", r.reason);
}

#[test]
fn wrong_input_is_an_error_before_anything_runs() {
    let d = Dir::new("input");
    let s = study(&d, DECK, |_| ()).unwrap_or_else(|e| panic!("{}", e.message()));
    let mut ran = 0;
    let specs: Vec<RunSpec> = (0..50)
        .map(|i| {
            run(
                i,
                if i % 2 == 0 {
                    &[("R1", Op::Scale(1.0))]
                } else {
                    &[("R33", Op::Scale(1.0))]
                },
            )
        })
        .collect();
    let e = s
        .run_batch(&specs, None, |_| {
            ran += 1;
            ControlFlow::Continue(())
        })
        .expect_err("R33");
    // once, not 25 times
    assert_eq!(e.message().lines().count(), 1, "{}", e.message());
    assert!(e.message().contains("R33") && e.message().contains("did you mean r3"));
    assert_eq!((ran, e.exit_code()), (0, 2));
    let e = study(&d, DECK, |o| {
        o.goals = vec![Goal {
            name: "gain".into(),
            ..Goal::default()
        }]
    });
    assert!(e.err().expect("goal").message().contains("gain: no .meas"));
    let e = study(&d, &DECK.replace("47k", "{mc(47k,0.1)}"), |_| ());
    assert!(e.err().expect("mc").message().contains("mc()"));
    let e = study(&d, &DECK.replace("qm\nQ2", "nomodel\nQ2"), |_| ());
    assert_eq!(e.err().expect("deck error").exit_code(), 3);
}

type Kill = Arc<Mutex<Box<dyn FnMut() + Send>>>;

/// Worker processes; the test can kill them.
#[derive(Debug)]
struct Killable {
    local: Local,
    live: Arc<Mutex<Kills>>,
}

#[derive(Default)]
struct Kills(Vec<Kill>);

impl std::fmt::Debug for Kills {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} workers", self.0.len())
    }
}

impl Transport for Killable {
    fn start(&self) -> std::io::Result<Conn> {
        let c = self.local.start()?;
        let kill: Kill = Arc::new(Mutex::new(c.kill));
        self.live.lock().unwrap().0.push(Arc::clone(&kill));
        Ok(Conn {
            kill: Box::new(move || (kill.lock().unwrap())()),
            ..c
        })
    }
}

#[test]
fn worker_processes_give_the_same_and_survive_a_kill() {
    let d = Dir::new("procs");
    let deck = d.deck("a.cir", DECK);
    let live = Arc::new(Mutex::new(Kills::default()));
    let open = |jobs: usize| {
        let mut o = StudyOptions::new(opts());
        o.jobs = jobs;
        let t = Killable {
            local: Local {
                exe: fs_spec::bin_exe!("fastspice"),
                args: vec![],
                flag: RUN_WORKER_FLAG,
                deck: deck.clone(),
            },
            live: Arc::clone(&live),
        };
        Study::open(&deck, o, Some(Box::new(t))).unwrap_or_else(|e| panic!("{}", e.message()))
    };
    let specs: Vec<RunSpec> = (0..12)
        .map(|i| {
            run(
                i,
                &[
                    ("R*", Op::Scale(1.0 + 0.01 * i as f64)),
                    ("Q1(BF)", Op::Add(i as f64)),
                ],
            )
        })
        .collect();
    let threads = study(&d, DECK, |o| o.jobs = 3).unwrap_or_else(|e| panic!("{}", e.message()));
    let want = batch(&threads, &specs);
    let procs = open(3);
    assert_eq!(batch(&procs, &specs), want);
    // the workers live on: a second batch starts no more
    let n = live.lock().unwrap().0.len();
    assert!(n <= 3, "{n}");
    assert_eq!(batch(&procs, &specs[3..5]), want[3..5]);
    assert_eq!(live.lock().unwrap().0.len(), n);
    drop(procs);
    // kill the only worker after run 4: run 5 is lost, the others are not
    let one = open(1);
    live.lock().unwrap().0.clear();
    let mut got = Vec::new();
    one.run_batch(&specs, None, |r| {
        if r.index == 4 {
            let k = Arc::clone(&live.lock().unwrap().0[0]);
            (k.lock().unwrap())();
        }
        got.push(r);
        ControlFlow::Continue(())
    })
    .unwrap_or_else(|e| panic!("{}", e.message()));
    for (i, (g, w)) in got.iter().zip(&want).enumerate() {
        if i == 5 {
            assert_eq!(g.status, Status::Internal, "{}", g.reason);
        } else {
            assert_eq!(g, w);
        }
    }
    assert_eq!(got.len(), 12);
}

#[test]
fn a_batch_can_be_stopped() {
    let d = Dir::new("stop");
    // a run that would take far longer than the test
    let long = DECK.replace(".tran 0 30u 0 50n", ".tran 0 1000 0 1n");
    let s = study(&d, &long, |o| o.jobs = 2).unwrap_or_else(|e| panic!("{}", e.message()));
    let cancel = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|t| {
        t.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(200));
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        let r = s.run_batch(&[run(0, &[]), run(1, &[])], Some(&cancel), |_| {
            ControlFlow::Continue(())
        });
        assert!(matches!(r, Err(StudyError::Job(JobError::Cancelled))));
    });
}

/// `rand()`, `random()`, `white()` and COUNTER `pseudo` depend on their argument only: every run
/// of a study sees the same numbers, also when another value of the deck changes, and in any
/// order of the runs.
#[test]
fn random_sources_are_the_same_in_every_run() {
    let d = Dir::new("rand");
    let deck = "* t\nV1 t 0 PULSE(0 1 .5u 1n 1n .5u 1u)\n\
                B1 a 0 V=rand(time*1e6)\nB2 b 0 V=random(time*1e6)\nB3 c 0 V=white(time*1e6)\n\
                A1 t 0 0 0 e 0 0 0 COUNTER pseudo=2 Iout=1m cycles=1\nR1 e 0 1k\nR2 a f 1k\n\
                C2 f 0 1n\n.meas tran ma avg V(a)\n.meas tran mb avg V(b)\n\
                .meas tran mc avg V(c)\n.meas tran me avg V(e)\n.meas tran mf avg V(f)\n\
                .tran 0 20u 0 20n\n.end\n";
    let s = study(&d, deck, |o| o.jobs = 2).unwrap();
    let specs = [
        run(1, &[]),
        run(2, &[("R2", Op::Set(2e3))]),
        run(3, &[]),
        run(9, &[]),
    ];
    let got = batch(&s, &specs);
    assert_eq!(got.len(), 4);
    let of = |i: u64| {
        let r = got.iter().find(|r| r.index == i).unwrap();
        assert_eq!(r.status, Status::Ok, "{}", r.reason);
        bits(r)
    };
    let (a, b) = (of(1), of(2));
    assert_eq!(a, of(3));
    assert_eq!(a, of(9));
    assert!(
        a.iter()
            .all(|(n, v)| v.is_some_and(|v| v != 0) || n == "mc"),
        "{a:?}"
    );
    for (x, y) in a.iter().zip(&b) {
        // (the time points follow R2 C2, so averages may move in their last digits)
        let (p, q) = (f64::from_bits(x.1.unwrap()), f64::from_bits(y.1.unwrap()));
        if x.0 == "mf" {
            assert!(p != q, "R2 acts");
        } else {
            assert!((p - q).abs() < 1e-3, "{}: {p} {q}", x.0);
        }
    }
}
