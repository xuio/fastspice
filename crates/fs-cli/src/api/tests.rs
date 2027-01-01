use super::*;

const PART: &str = ".subckt DEMO_NMOS d g s\n.param rds=12m vth=2.1\nR_d d d1 {rds}\nM1 d1 g s s M_CORE\n\
                    .model M_CORE NMOS (VTO={vth} KP=80)\n.ends DEMO_NMOS\n";

fn nmos(card: &str) -> String {
    format!("* t\n{PART}Vds d 0 0.1\nVgs g 0 5\nX1 d g 0 DEMO_NMOS\n{card}\n.end\n")
}

fn rc(title: &str, card: &str) -> String {
    format!(
        "* {title}\n.param rs=1k\nV1 in 0 PULSE(0 1 0 1n 1n 1u 2u) AC 1\nR1 in out {{rs}}\nC1 out 0 1n\n{card}\n.end\n"
    )
}

/// Ends only by its time limit.
fn endless(title: &str) -> String {
    rc(title, ".tran 0 1000 0 1n")
}

fn read(t: impl Into<String>) -> Circuit {
    Circuit::from_text(t).unwrap_or_else(|e| panic!("{e}"))
}

fn bits(o: &Output) -> Vec<(String, Vec<u64>)> {
    let of = |v: &Vector| match v {
        Vector::F64(v) => v.iter().map(|x| x.to_bits()).collect(),
        Vector::F32(v) => v.iter().map(|x| x.to_bits().into()).collect(),
        Vector::Complex(v) => v
            .iter()
            .flat_map(|z| [z.re.to_bits(), z.im.to_bits()])
            .collect(),
    };
    let all = o.steps().iter().flat_map(|s| &s.vectors);
    all.map(|(n, v)| (n.clone(), of(v))).collect()
}

/// A thread as tokio and rayon have them.
fn small<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|s| {
        let t = std::thread::Builder::new().stack_size(2 << 20);
        t.spawn_scoped(s, f).unwrap().join().unwrap()
    })
}

#[test]
fn types_go_to_other_threads() {
    fn ok<T: Send + Sync + 'static>() {}
    ok::<Circuit>();
    ok::<Library>();
    ok::<State>();
    ok::<CircuitOptions>();
    ok::<Run>();
    ok::<Cancel>();
    ok::<Output>();
    ok::<Error>();
    ok::<Finding>();
}

#[test]
fn results_of_each_analysis() {
    let run = Run::new();
    let op = read(nmos(".op")).run(&run).unwrap();
    let s = op.step();
    let i = s.value("i(VDS)").unwrap();
    assert!(i < -1.0 && s.value("V(d)") == Some(0.1), "{i}");
    assert!(s.axis().is_none() && s.value("V(nope)").is_none());

    let dc = read(nmos(".dc Vgs 0 10 0.1"))
        .run(&run.clone().vectors(&["I(Vds)", "V(nope)"]))
        .unwrap();
    let s = dc.step();
    let (name, x) = s.axis().unwrap();
    assert!(
        name.eq_ignore_ascii_case("vgs") && x.len() == 101,
        "{name} {}",
        x.len()
    );
    assert_eq!(s.real("I(Vds)").unwrap().len(), 101);
    assert!(s.value("I(Vds)").is_none() && s.complex("I(Vds)").is_none());
    assert_eq!(
        (s.missing(), s.names().count()),
        (&["V(nope)".to_string()][..], 2)
    );

    let ac = read(rc("ac", ".ac dec 20 1k 1g")).run(&run).unwrap();
    let s = ac.step();
    let (name, f) = s.axis().unwrap();
    let v = s.complex("V(out)").unwrap();
    assert!(name == "frequency" && f[0] == 1e3 && f.len() == v.len());
    let last = v[v.len() - 1];
    assert!(
        (last.db() + 75.96).abs() < 0.01 && (last.degrees() + 90.0).abs() < 0.1,
        "{last:?}"
    );
    assert!(s.real("V(out)").is_none());

    let t = rc(
        "tran",
        ".tran 4u\n.meas tran top MAX V(out)\n.meas tran no FIND V(out) WHEN V(out)=7",
    );
    let c = read(t);
    let out = c.run(&run.clone().log()).unwrap();
    let s = out.step();
    let (name, t) = s.axis().unwrap();
    assert!(name == "time" && t[0] == 0.0 && t[t.len() - 1] == 4e-6);
    let v = s.real("V(out)").unwrap();
    let top = v
        .iter()
        .copied()
        .fold(0.0, |a, b| if b > a { b } else { a });
    assert_eq!(s.meas("TOP"), Some(&Measured::Real(top)));
    assert!(matches!(s.meas("no"), Some(Measured::Failed(_))) && s.all_meas().len() == 2);
    assert!(out.log().is_some_and(|l| l.contains("top")) && out.elapsed() > Duration::ZERO);

    let few = c.run(&run.clone().no_vectors()).unwrap();
    assert_eq!((few.step().names().count(), few.log()), (0, None));
    assert_eq!(few.step().meas("top"), s.meas("top"));
    let f32s = c.run(&run.float32()).unwrap();
    assert!(matches!(f32s.step().vector("V(out)"), Some(Vector::F32(_))));
    assert!(f32s.step().real("V(out)").is_none() && f32s.step().axis().is_some());
    let owned = out.into_steps().remove(0).into_vectors();
    assert!(owned.iter().any(|(n, _)| n == "V(out)"));
}

#[test]
fn a_value_that_is_set_is_the_value_typed() {
    let card = ".tran 4u\n.meas tran top MAX V(out)";
    let c = read(rc("set", card));
    let before = c.run(&Run::new()).unwrap();
    let typed = read(rc("set", card).replace("rs=1k", "rs=2200"))
        .run(&Run::new())
        .unwrap();
    let set = c.run(&Run::new().set("rs", 2200.0)).unwrap();
    assert_eq!(bits(&set), bits(&typed));
    assert_ne!(bits(&set), bits(&before));
    let scaled = c.run(&Run::new().scale("RS", 2.2)).unwrap();
    assert_eq!(bits(&scaled), bits(&typed));
    let after = c.run(&Run::new()).unwrap();
    assert_eq!(bits(&after), bits(&before));

    for r in [Run::new().set("Rloda", 1.0), Run::new().scale("Rloda", 2.0)] {
        let e = c.run(&r).unwrap_err();
        assert!(
            e.kind() == ErrorKind::BadRequest && e.to_string().contains("Rloda"),
            "{e}"
        );
    }

    let c = read(rc(
        "steps",
        ".step param rs list 1k 2k\n.param cap=1\n.tran 1u",
    ));
    let o = c.run(&Run::new().vectors(&["V(out)"])).unwrap();
    assert_eq!(o.steps().len(), 2);
    assert_eq!(o.steps()[1].params(), &[("rs".to_string(), 2e3)]);
    let hot = c
        .run(&Run::new().set("temp", 100.0).vectors(&["V(out)"]))
        .unwrap();
    assert_eq!(hot.steps().len(), 2);
}

#[test]
fn errors_say_what_where_and_why() {
    let refused = |t: &str| Circuit::from_text(t).unwrap_err();
    let e = refused("* t\nV1 a 0 1\nX1 a 0 NOPE\n.op\n.end\n");
    let f = &e.findings()[0];
    assert_eq!(
        (e.kind(), f.construct(), f.line(), f.file()),
        (ErrorKind::Unresolved, Some("X"), Some(3), None),
        "{e}"
    );
    assert!(!f.is_warning() && e.code() == f.code() && f.message().to_lowercase().contains("nope"));

    for (line, about) in [
        ("D1 a 0 NOPE", Some("D")),
        ("R1 a 0 {nope(2)}", Some("nope")),
        (".pz V(a) V1", Some(".pz")),
        ("R1 a 0 {nope*2}", None),
    ] {
        let e = refused(&format!("* t\nV1 a 0 1\n{line}\n.op\n.end\n"));
        let f = &e.findings()[0];
        assert_eq!(
            (e.kind(), f.construct(), f.line()),
            (ErrorKind::Unresolved, about, Some(3)),
            "{e}"
        );
    }

    let e = refused("* t\n.include nope.lib\nV1 a 0 1\nR1 a 0 1\n.op\n.end\n");
    assert_eq!(
        (e.kind(), e.findings()[0].line()),
        (ErrorKind::FileNotFound, Some(2)),
        "{e}"
    );
    let e = refused("* t\nV1 a 0 1\nR1 a 0 {1+}\n.op\n.end\n");
    assert_eq!(
        (e.kind(), e.findings()[0].line()),
        (ErrorKind::Syntax, Some(3)),
        "{e}"
    );
    let e = Circuit::from_file("no/such/file.net").unwrap_err();
    assert_eq!(e.kind(), ErrorKind::FileNotFound, "{e}");
    let e = Circuit::from_file(std::env::temp_dir()).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Io, "{e}");

    let fails = |t: &str| read(t).run(&Run::new()).unwrap_err();
    let e = fails("* t\nV1 a 0 1\nR1 a b 1k\nB1 b 0 I=V(b)**0.5*(1/0)\n.op\n.end\n");
    assert_eq!(
        (e.kind(), e.code()),
        (ErrorKind::NoOperatingPoint, "run:op-failed"),
        "{e}"
    );
    let e = fails("* t\nV1 a 0 1\nV2 a 0 2\n.op\n.end\n");
    assert_eq!(e.kind(), ErrorKind::NoOperatingPoint, "{e}");
    let e: Box<dyn std::error::Error + Send + Sync> = Box::new(e);
    assert!(!e.to_string().is_empty());

    // the line is that of the included file
    let d = fs_spec::tempdir::TempDir::new("fs_api_inc");
    std::fs::write(
        d.path().join("part.lib"),
        ".subckt P a\nR1 a 0 {1+}\n.ends\n",
    )
    .unwrap();
    let t = "* t\n.include part.lib\nV1 a 0 1\nX1 a P\n.op\n.end\n";
    let e = Circuit::options()
        .folder(d.path())
        .from_text(t)
        .unwrap_err();
    let f = &e.findings()[0];
    assert!(
        f.file().is_some_and(|p| p.ends_with("part.lib")) && f.line() == Some(2),
        "{f:?}"
    );
    assert!(
        Circuit::options()
            .library_folder(d.path())
            .from_text(t)
            .unwrap_err()
            .kind()
            == ErrorKind::Syntax
    );
}

#[test]
fn codes_have_a_kind_and_a_construct() {
    use ErrorKind::*;
    let e = Severity::Error;
    for (code, k, c) in [
        ("lt:elem:X:unresolved", Unresolved, Some("X")),
        ("lt:include:missing", FileNotFound, Some(".include")),
        ("syntax:expr", Syntax, None),
        ("lt:elem:R", Syntax, Some("R")),
        ("lt:param:cycle", BadValue, Some(".param")),
        ("lt:analysis:multiple", BadValue, None),
        ("lt:dot:print", Other, Some(".print")),
        // A word of the code is no part
        ("lt:model:unresolved:D", Unresolved, Some("D")),
        ("lt:model:type:Q:njf", Other, Some("Q")),
        ("lt:model:nmos:level9", Other, Some("nmos")),
        ("lt:model:VDMOS:param:kp", BadValue, Some("VDMOS")),
        ("lt:model:bin:expr", Syntax, Some(".model")),
        ("lt:adev:OTA:value:g", BadValue, Some("OTA")),
        ("lt:adev:param:frob", BadValue, Some("A")),
        ("lt:adev:value:cycles", BadValue, Some("A")),
        ("lt:elem:duplicate", Syntax, None),
        ("lt:dot:unknown:pz", Unresolved, Some(".pz")),
        ("lt:func:recursive", BadValue, Some(".func")),
    ] {
        assert_eq!(
            (kind(code, e), construct(code).as_deref()),
            (k, c),
            "{code}"
        );
    }
    let not = Severity::Unsupported;
    assert_eq!(kind("lt:model:VDMOS:x", not), Unsupported);
    assert_eq!(kind("lt:func:nope", not), Unresolved);
    assert_eq!(kind("lt:func:mc:runtime", not), Unsupported);
}

fn deep(kind: &str, n: usize) -> String {
    let b = |v: String| format!("* deep\nV1 a 0 1\nB1 b 0 V={v}\nR1 b 0 1\n.op\n.end\n");
    let many = |f: &dyn Fn(usize) -> String| (1..=n).map(f).collect::<String>();
    match kind {
        "paren" => b(format!("{}V(a){}", "(".repeat(n), ")".repeat(n))),
        "minus" => b(format!("{}V(a)", "-".repeat(n))),
        "if" => b(format!("{}V(a){}", "if(V(a)>2,1,".repeat(n), ")".repeat(n))),
        "sum" => b(format!("V(a){}", "+V(a)*V(a)".repeat(n))),
        "call" => format!(
            "* deep\n.func f(x) {{1+x/2}}\nV1 a 0 0\nB1 b 0 V=tanh({}V(a){})\nR1 b 0 1\n.op\n.end\n",
            "f(".repeat(n),
            ")".repeat(n)
        ),
        "param" => format!(
            "* deep\n.param p0=1 {}\nR1 b 0 {{p{n}}}\nI1 0 b 1\n.op\n.end\n",
            many(&|k| format!("\n+ p{k}={{p{}+1}}", k - 1))
        ),
        "meas" => format!(
            "* deep\nV1 a 0 1\nR1 a 0 1\n.op\n.meas op x PARAM {}1{}\n.end\n",
            "(".repeat(n),
            ")".repeat(n)
        ),
        _ => format!(
            "* deep\n.subckt s0 a\nR1 a 0 1\n.ends\n{}X1 b s{n}\nI1 0 b 1\n.op\n.end\n",
            many(&|k| format!(".subckt s{k} a\nX1 a s{}\n.ends\n", k - 1))
        ),
    }
}

/// `n` for a circuit that has to run, then one that may be refused (how much a level takes
/// depends on the build), then one that has to be. A stack overflow would end the test program.
fn nested(kind: &str, runs: &[usize], refused: &[usize]) {
    let run = |n| {
        let begin = Instant::now();
        let r = small(|| Circuit::from_text(deep(kind, n)).and_then(|c| c.run(&Run::new())));
        println!("{kind} {n}: {:?}, {:.0?}", r.is_ok(), begin.elapsed());
        r.map(|_| ())
    };
    for &n in runs {
        run(n).unwrap_or_else(|e| panic!("{kind} {n}: {e:.200}"));
    }
    for (&n, last) in refused.iter().zip([false, true]) {
        match run(n) {
            Ok(()) => assert!(!last, "{kind} {n} runs"),
            Err(e) => {
                let is = (e.kind(), e.code());
                assert_eq!(
                    is,
                    (ErrorKind::Unsupported, "fs:nesting"),
                    "{kind} {n}: {e:.200}"
                );
            }
        }
    }
}

#[test]
fn nested_brackets() {
    nested("paren", &[30, 200, 800], &[5_000, 100_000]);
    nested("minus", &[30, 200, 800], &[5_000, 100_000]);
}

#[test]
fn nested_if() {
    nested("if", &[30, 200, 800], &[5_000, 100_000]);
}

#[test]
fn nested_sum() {
    nested("sum", &[30, 200, 800], &[5_000, 100_000]);
}

#[test]
fn nested_calls() {
    nested("call", &[30, 200, 800], &[5_000, 100_000]);
}

/// `x` twice in a function is twice the work for every level around it. The time limit ends
/// it before the first step of the simulation.
#[test]
fn the_time_limit_holds_while_functions_are_expanded() {
    let (open, close) = ("f(".repeat(50), ")".repeat(50));
    for card in [".op", ".tran 1u"] {
        let c = read(format!(
            "* levels\n.func f(x) {{(x+x)/2+0.01}}\nV1 a 0 0\nB1 b 0 V={open}V(a){close}\n\
             R1 b 0 1\n{card}\n.end\n"
        ));
        let begin = Instant::now();
        let e = c.run(&Run::new().time_limit(Duration::from_millis(200)));
        let e = e.map(|_| ()).expect_err(card);
        assert_eq!(e.kind(), ErrorKind::TimeLimit, "{card}: {e}");
        assert!(e.to_string().contains("nested .func calls?"), "{card}: {e}");
        assert!(begin.elapsed() < Duration::from_secs(20), "{card}");
    }
}

#[test]
fn nested_param() {
    nested("param", &[30, 200, 800], &[10_000, 100_000]);
}

#[test]
fn nested_meas_and_subckt() {
    nested("meas", &[30, 200, 800], &[5_000, 100_000]);
    nested("sub", &[150], &[]);
}

#[test]
fn time_limit_and_cancel_end_a_run() {
    let far = Run::new().time_limit(Duration::from_secs(60)).no_vectors();
    let long = "+V(in)*V(in)".repeat(300);
    let deep = endless("deep").replace("C1 ", &format!("B9 z 0 V=V(in){long}\nC1 "));
    small(|| {
        for (t, is_deep) in [(endless("flat"), false), (deep, true)] {
            let c = read(t);
            assert_eq!(c.0.deep.load(Ordering::Relaxed), is_deep);
            let begin = Instant::now();
            let e = c
                .run(&Run::new().time_limit(Duration::from_millis(100)))
                .unwrap_err();
            assert_eq!(e.kind(), ErrorKind::TimeLimit);
            let stop = Cancel::new();
            std::thread::scope(|s| {
                s.spawn(|| {
                    std::thread::sleep(Duration::from_millis(100));
                    stop.cancel();
                });
                let e = c.run(&far.clone().cancel(&stop)).unwrap_err();
                assert_eq!(e.kind(), ErrorKind::Cancelled);
            });
            assert!(stop.is_cancelled() && begin.elapsed() < Duration::from_secs(20));
            // one that was cancelled before does not start
            assert_eq!(
                c.run(&far.clone().cancel(&stop)).unwrap_err().kind(),
                ErrorKind::Cancelled
            );
        }
    });
}

/// `n` stages of R, C and a diode, for analyses that take a while.
fn stages(n: usize, card: &str) -> String {
    let all: String = (1..=n)
        .map(|k| format!("R{k} n{} n{k} 10\nC{k} n{k} 0 1p\nD{k} n{k} 0 DX\n", k - 1))
        .collect();
    format!(
        "* stages\nV1 n0 0 PULSE(0 1 0 10n 10n 1u 2u) AC 1\n{all}.model DX D(IS=1e-14)\n{card}\n.end\n"
    )
}

/// A time limit and a cancel end the analyses that are no transient too, in the middle of
/// a sweep; without one that is reached the results are the same.
#[test]
fn time_limit_and_cancel_end_every_analysis() {
    let far = Run::new().time_limit(Duration::from_secs(600));
    // (a `.tf` is over as soon as it has its operating point: a large one)
    for (n, ms, few, many) in [
        (200, 50, ".ac lin 50 1 1g", ".ac lin 40000 1 1g"),
        (200, 50, ".dc V1 0 1 0.02", ".dc V1 0 1 5u"),
        (
            200,
            50,
            ".noise V(n1) V1 lin 50 1 1g",
            ".noise V(n1) V1 lin 40000 1 1g",
        ),
        (200, 50, ".hb 500k", ".hb 500k"),
        (20000, 5, ".tf V(n1) V1", ".tf V(n1) V1"),
    ] {
        let c = read(stages(5, few));
        let plain = c.run(&Run::new()).unwrap();
        assert_eq!(bits(&plain), bits(&c.run(&far).unwrap()), "{few}");

        let c = read(stages(n, many));
        let (begin, soon) = (Instant::now(), Duration::from_millis(ms));
        let e = c.run(&Run::new().no_vectors().time_limit(soon));
        let e = e.map(|_| ()).expect_err(many);
        assert_eq!(e.kind(), ErrorKind::TimeLimit, "{many}: {e}");
        let stop = Cancel::new();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(soon);
                stop.cancel();
            });
            let e = c.run(&far.clone().no_vectors().cancel(&stop));
            let e = e.map(|_| ()).expect_err(many);
            assert_eq!(e.kind(), ErrorKind::Cancelled, "{many}: {e}");
        });
        assert!(begin.elapsed() < Duration::from_secs(20), "{many}");
    }
}

/// Good, refused, endless, cancelled and panicking runs at the same time: each gets its own end.
#[test]
fn one_bad_run_does_not_touch_the_others() {
    let good = read(rc("good", ".tran 20u"));
    let dc = read(nmos(".dc Vgs 0 10 0.1"));
    let bad = read(rc("panic here", ".tran 20u"));
    let slow = read(endless("slow"));
    let run = Run::new().time_limit(Duration::from_secs(60));
    let (want, want_dc) = (bits(&good.run(&run).unwrap()), bits(&dc.run(&run).unwrap()));
    let set = |k: usize| run.clone().set("rs", 500.0 + 100.0 * (k % 5) as f64);
    let sets: Vec<_> = (0..5).map(|k| bits(&good.run(&set(k)).unwrap())).collect();
    std::thread::scope(|s| {
        for n in 0..6 {
            let (good, dc, bad, slow, run, want, want_dc, sets, set) =
                (&good, &dc, &bad, &slow, &run, &want, &want_dc, &sets, &set);
            let t = std::thread::Builder::new().stack_size(2 << 20);
            t.spawn_scoped(s, move || {
                for k in n..n + 12 {
                    match k % 6 {
                        0 => assert_eq!(&bits(&good.run(run).unwrap()), want),
                        1 => assert_eq!(&bits(&dc.run(run).unwrap()), want_dc),
                        2 => {
                            let e = bad.run(run).unwrap_err();
                            assert_eq!(e.kind(), ErrorKind::Internal);
                            assert!(e.to_string().contains("a test panics here"), "{e}");
                        }
                        3 => {
                            let r = run.clone().time_limit(Duration::from_millis(30));
                            assert_eq!(slow.run(&r).unwrap_err().kind(), ErrorKind::TimeLimit);
                        }
                        4 => {
                            let r = Circuit::from_text("* t\nX1 a NOPE\n.op\n.end");
                            assert_eq!(r.unwrap_err().kind(), ErrorKind::Unresolved);
                        }
                        _ => assert_eq!(bits(&good.run(&set(k)).unwrap()), sets[k % 5]),
                    }
                }
            })
            .unwrap();
        }
    });
}

#[test]
fn many_runs_come_back_in_their_order() {
    let c = read(rc("many", ".tran 4u"));
    let rs = |k: usize| 500.0 + 50.0 * k as f64;
    let mut runs: Vec<_> = (0..20).map(|k| Run::new().set("rs", rs(k))).collect();
    runs[7] = Run::new().set("nope", 1.0);
    let one_by_one: Vec<_> = runs
        .iter()
        .map(|r| c.run(r).map(|o| bits(&o)).ok())
        .collect();
    for jobs in [0, 1, 4, 100] {
        let seen = Mutex::new(Vec::new());
        let all = c.run_many(&runs, jobs, |i, r| {
            seen.lock().unwrap().push((i, r.is_ok()))
        });
        let all: Vec<_> = all.iter().map(|r| r.as_ref().map(bits).ok()).collect();
        assert_eq!(all, one_by_one, "{jobs} jobs");
        let mut seen = seen.into_inner().unwrap();
        seen.sort();
        assert_eq!(seen, (0..20).map(|i| (i, i != 7)).collect::<Vec<_>>());
    }
    assert!(c.run_many(&[], 4, |_, _| ()).is_empty());

    // the first one that ends cancels the rest
    let (slow, stop) = (read(endless("slow")), Cancel::new());
    let mut runs = vec![Run::new().no_vectors().cancel(&stop); 8];
    runs[0] = Run::new().time_limit(Duration::from_millis(50));
    let all = slow.run_many(&runs, 3, |_, _| stop.cancel());
    let kinds: Vec<_> = all.iter().map(|r| r.as_ref().unwrap_err().kind()).collect();
    assert_eq!(kinds[0], ErrorKind::TimeLimit);
    assert!(
        kinds[1..].iter().all(|k| *k == ErrorKind::Cancelled),
        "{kinds:?}"
    );
}

const BUCK: &str = "* buck\nVin vin 0 12\nVg gate 0 PULSE(0 5 0 100n 100n 4.9u 10u)\n\
                    S1 vin sw gate 0 SWH\nS2 sw 0 0 gate SWL\nL1 sw out 100u\nC1 out 0 10u\n\
                    Iload out 0 0\nR1 out 0 {rl}\n.param rl=5\n\
                    .model SWH SW(Ron=10m Roff=100meg Vt=2.5 Vh=0)\n\
                    .model SWL SW(Ron=10m Roff=100meg Vt=-2.5 Vh=0)\n.tran 0 3m 0 100n\n.end\n";

#[test]
fn runs_go_on_from_a_state() {
    let c = read(BUCK);
    let s = c.settle(&Run::new()).unwrap();
    assert!((s.period().unwrap() - 10e-6).abs() < 1e-9, "{s:?}");
    let v = s.get("V(out)").unwrap();
    assert!((v - 5.9).abs() < 0.3, "{v}");
    assert_eq!(s.get("V(nope)"), None);

    // goes on where it was, any number at the same time, and the state stays as it is
    let on = Run::new().duration(20e-6);
    let (o, end) = s.run(&on).unwrap();
    assert_eq!(o.step().axis().unwrap().1[0], 0.0);
    assert_eq!(o.step().real("V(out)").unwrap()[0], v);
    assert_eq!(end.period(), s.period());
    assert!((end.time() - s.time() - 20e-6).abs() < 1e-12);
    let same = std::thread::scope(|t| {
        let runs: Vec<_> = (0..4).map(|_| t.spawn(|| s.run(&on).unwrap().0)).collect();
        runs.into_iter()
            .all(|r| bits(&r.join().unwrap()) == bits(&o))
    });
    assert!(same);

    // the text has all of it
    let back = c.load_state(&s.to_text(), &Run::new()).unwrap();
    assert_eq!(back.time().to_bits(), s.time().to_bits());
    assert_eq!(back.period(), None);
    assert_eq!(bits(&back.run(&on).unwrap().0), bits(&o));

    // a load step and another value, from here on
    let step = Run::new()
        .duration(100e-6)
        .source("iload", "PULSE(0 2 10u 100n 100n 1)");
    let (o, end) = s.run(&step).unwrap();
    let out = o.step().real("V(out)").unwrap();
    assert!(out.iter().copied().fold(f64::MAX, fs_spec::fmin) < v - 0.2);
    assert_eq!(end.period(), None);
    let (o, _) = s.run(&on.clone().set("rl", 2.5)).unwrap();
    let i = o.step().real("I(R1)").unwrap()[1].abs();
    assert!((i - v / 2.5).abs() < 0.1, "{i}");
}

/// The API gives the bits of the calls behind `fastspice.settle` of Python.
#[test]
fn a_state_has_the_bits_of_the_other_door() {
    let dir = std::env::temp_dir().join(format!("fs_api_state_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("buck.net");
    std::fs::write(&deck, BUCK).unwrap();
    let o = Opts {
        raw_double: true,
        ..Opts::default()
    };
    let span = |t| Span {
        tstop: Some(t),
        tmax: None,
    };
    let ctl = Control::default;
    let (a, _) = Settled::settle(&deck, &o, vec![], span(103.7e-6), false, ctl()).unwrap();
    let req = JobRequest {
        vectors: VectorSel::All,
        api: true,
        ..JobRequest::default()
    };
    let (out, _) = a
        .run(&Changes::default(), span(50e-6), &req, ctl())
        .unwrap();

    let c = Circuit::from_file(&deck).unwrap();
    let s = c.state_at(103.7e-6, &Run::new()).unwrap();
    assert_eq!(s.to_text(), a.text());
    let run = Run::new().duration(50e-6);
    let mine = s.run(&run).unwrap().0;
    assert_eq!(bits(&mine), bits(&c.0.output(out, &run)));
}

#[test]
fn what_a_state_refuses() {
    let c = read(BUCK);
    let bad = |e: Error, name: &str| {
        assert_eq!(e.kind(), ErrorKind::BadRequest, "{e}");
        assert!(e.to_string().contains(name), "{e}");
    };
    bad(
        c.run(&Run::new().source("Iload", "1")).unwrap_err(),
        "State",
    );
    bad(c.run(&Run::new().duration(1e-3)).unwrap_err(), "duration");
    bad(
        c.settle(&Run::new().source("Iload", "1")).unwrap_err(),
        "source",
    );
    bad(c.settle(&Run::new().set("nope", 1.0)).unwrap_err(), "nope");
    bad(c.state_at(-1.0, &Run::new()).unwrap_err(), "positive");
    bad(c.load_state("nothing", &Run::new()).unwrap_err(), "state");
    let s = c.state_at(20e-6, &Run::new()).unwrap();
    let on = Run::new().duration(1e-6);
    bad(c.state_at(20e-6, &on).unwrap_err(), "duration");
    let e = c.load_state(&s.to_text(), &Run::new().set("nope", 1.0));
    bad(e.unwrap_err(), "nope");
    bad(
        s.run(&on.clone().source("Inope", "1")).unwrap_err(),
        "Inope",
    );
    bad(
        s.run(&on.clone().source("Iload", "1\nR9 out 0 1"))
            .unwrap_err(),
        "Iload",
    );
    bad(s.run(&on.clone().set("nope", 1.0)).unwrap_err(), "nope");
    let stepped = read(BUCK.replace(".tran", ".step param rl 1 3 1\n.tran"));
    bad(stepped.settle(&Run::new()).unwrap_err(), ".step");
    let e = (s.run(
        &Run::new()
            .duration(1e3)
            .time_limit(Duration::from_millis(50)),
    ))
    .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::TimeLimit);
    let stop = Cancel::new();
    stop.cancel();
    let e = s.run(&on.cancel(&stop)).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Cancelled);
}

/// Deep nesting goes to the large thread here too, from any call and when it is freed.
#[test]
fn a_deep_circuit_has_states() {
    small(|| {
        let deep = format!("{}rl{}", "(".repeat(800), ")".repeat(800));
        let c = read(BUCK.replace("{rl}", &format!("{{{deep}}}")));
        let s = c.state_at(20e-6, &Run::new()).unwrap();
        drop(c);
        let (o, end) = s.run(&Run::new().duration(1e-6)).unwrap();
        drop(s);
        assert!(o.step().real("V(out)").unwrap().len() > 2);
        drop(end);
    });
}

#[test]
fn another_analysis_is_as_if_typed() {
    let typed = |card: &str| read(rc("cards", card));
    let cards = [
        ".op",
        ".dc V1 0 5 0.5",
        ".AC dec 20 100k 1g",
        ".tran 0 4u 0 10n",
        ".tran 4u uic",
        ".tf V(out) V1",
        ".noise V(out) V1 dec 5 1k 1meg",
        ".step param rs 1k 3k 1k\n.op",
    ];
    for from in cards {
        let c = typed(from);
        for to in &cards[..7] {
            let (a, step) = (c.with_analysis(to).unwrap(), from.starts_with(".step"));
            let b = if step {
                typed(&format!(".step param rs 1k 3k 1k\n{to}"))
            } else {
                typed(to)
            };
            let runs = [Run::new(), Run::new().set("C1", 2e-9)];
            for run in &runs[..if step { 1 } else { 2 }] {
                let (x, y) = (a.run(run).unwrap(), b.run(run).unwrap());
                assert_eq!(x.steps().len(), y.steps().len(), "{from} -> {to}");
                assert_eq!(bits(&x), bits(&y), "{from} -> {to}");
            }
        }
    }
    let c = typed(".op");
    let kind = |card: &str| c.with_analysis(card).unwrap_err().kind();
    for bad in [
        "",
        "op",
        ".step param rs 1 2 1",
        ".op\nR9 out 0 1",
        ".tran 1 start=x",
    ] {
        assert_eq!(kind(bad), ErrorKind::BadRequest, "{bad:?}");
    }
    let told = |c: Result<Circuit, Error>| {
        let (at, e) = match c {
            Ok(c) => ("run", c.run(&Run::new()).unwrap_err()),
            Err(e) => ("read", e),
        };
        (at, e.kind(), e.code().to_string(), e.to_string())
    };
    let text = |card| Circuit::from_text(rc("cards", card));
    for bad in [".tran", ".dc Vnone 0 1 0.1"] {
        assert_eq!(told(c.with_analysis(bad)), told(text(bad)));
    }
    // the first one is as it was
    assert_eq!(
        bits(&c.run(&Run::new()).unwrap()),
        bits(&typed(".op").run(&Run::new()).unwrap())
    );
}

fn folder(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fs_api_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

const PARTS: &str = "* parts\n.param rlib=2k\n.func twice(x) {2*x}\n\
                     .subckt low in out\nR1 in out {twice(rlib)}\nC1 out 0 1n\nD1 out 0 dl\n.ends\n\
                     .subckt high in out\nC1 in out 1n\nR1 out 0 {rlib}\n.ends\n\
                     .model dl d(is=1e-12 n=1.5 cjo=10p)\n\
                     .subckt bad in out\nR1 in out {nothing}\n.ends\n";

/// All that a run or a refusal says.
fn told(r: &Result<Output, Error>) -> String {
    match r {
        Ok(o) => format!("{:?} {:?}", bits(o), o.warnings()),
        Err(e) => format!("{e:?}"),
    }
}

/// A circuit with the library is the one that has its card, in every way to run it.
#[test]
fn a_library_is_as_its_card() {
    let d = folder("library");
    let file = d.join("parts.lib");
    std::fs::write(&file, PARTS).unwrap();
    let lib = Library::read(&file).unwrap();
    let card = format!(".include {}", file.display());
    let cards = [
        ".op",
        ".dc V1 -1 2 0.1",
        ".ac dec 10 1k 10meg",
        ".tran 0 6u 0 20n",
        ".step param rs 1k 3k 1k\n.op",
        ".tran 0 6u 0 20n\n.meas tran m max V(out)",
    ];
    for (k, part) in ["low", "high", "bad", "none"].into_iter().enumerate() {
        for a in cards {
            let text = |first: &str| {
                format!(
                    "* t\n{first}\n.param rs=1k\nV1 a 0 SINE(0.2 1 1meg) AC 1\nRs a in {{rs}}\n\
                     X1 in out {part}\n{a}\n.end\n"
                )
            };
            // from a text in a folder, in the current one, and from a file
            let open = |how: usize, o: CircuitOptions, first: &str| match how {
                0 => o.folder(&d).from_text(text(first)),
                1 => o.from_text(text(first)),
                _ => {
                    let p = d.join(format!("circuit{k}.cir"));
                    std::fs::write(&p, text(first)).unwrap();
                    o.from_file(&p)
                }
            };
            for how in 0..3 {
                let typed = open(how, Circuit::options(), &card);
                let kept = open(how, Circuit::options().library(&lib), "*");
                let at = format!("{part} {a} {how}");
                let (typed, kept) = match (typed, kept) {
                    (Ok(t), Ok(k)) => (t, k),
                    (t, k) => {
                        let (t, k) = (t.unwrap_err(), k.unwrap_err());
                        assert_eq!(format!("{t:?}"), format!("{k:?}"), "{at}");
                        continue;
                    }
                };
                assert!(k < 2, "{at}");
                let all = |c: &Circuit| {
                    let run = Run::new();
                    let mut s = vec![told(&c.run(&run)), told(&c.run(&run))];
                    let set = [run.clone().set("Rs", 5e2), run.clone().scale("V1", 0.5)];
                    s.extend(c.run_many(&set, 2, |_, _| ()).iter().map(told));
                    s.push(told(&c.run(&run.clone().set("rlib", 3e3))));
                    s.push(told(
                        &c.with_analysis(".ac lin 3 1k 1meg").unwrap().run(&run),
                    ));
                    if a.starts_with(".tran") {
                        let st = c.state_at(3.3e-6, &run).unwrap();
                        s.push(st.to_text());
                        s.push(told(&st.run(&run.clone().duration(1e-6)).map(|r| r.0)));
                    }
                    s
                };
                assert_eq!(all(&typed), all(&kept), "{at}");
            }
        }
    }
    // later changes are not seen
    std::fs::write(&file, "* empty\n").unwrap();
    let c = Circuit::options().library(&lib);
    let c = c
        .from_text("* t\nV1 in 0 1\nX1 in out low\n.op\n.end")
        .unwrap();
    assert!(c.run(&Run::new()).is_ok());
}

/// `p` from the current folder.
fn relative(p: &Path) -> PathBuf {
    let here = std::env::current_dir().unwrap();
    let up: PathBuf = here.components().skip(1).map(|_| "..").collect();
    up.join(p.canonicalize().unwrap().strip_prefix("/").unwrap())
}

#[cfg(unix)]
#[test]
fn a_library_may_include_the_circuit() {
    let d = folder("around");
    let lib = d.join("around.lib");
    let text = |first: &str| {
        format!(
            "* t\n{first}\n.subckt inner a b\nR1 a b 1k\n.ends\nV1 in 0 1\nX1 in 0 outer\n.op\n.end\n"
        )
    };
    let (short, dots) = (relative(&d), d.join("..").join(d.file_name().unwrap()));
    for at in [&d, &short, &dots] {
        for name in ["a.cir", "<text>"] {
            let put = |t: &str| std::fs::write(d.join(name), t).unwrap();
            put(&text("*"));
            let around = "* l\n.subckt outer a b\nR1 a b 2k\n.ends\n.include ";
            std::fs::write(&lib, format!("{around}{name}\n")).unwrap();
            let kept = Library::read(at.join("around.lib")).unwrap();
            let with = |o: CircuitOptions| o.folder(at).library(&kept);
            let card = format!(".include {}", at.join("around.lib").display());
            let all = |c: Result<Circuit, Error>| c.and_then(|c| c.run(&Run::new()));
            // a text is another circuit than the file that the library includes
            let a = told(&all(with(Circuit::options()).from_text(text("*"))));
            let b = all(Circuit::options().folder(at).from_text(text(&card)));
            assert_eq!(a, told(&b), "{at:?} {name}");
            // the file itself; with the card it would include itself as well
            let a = all(Circuit::options().library(&kept).from_file(at.join(name)));
            put(&text(&card));
            let b = all(Circuit::from_file(at.join(name)));
            let of = |r: Result<Output, Error>| {
                let e = r.unwrap_err();
                let own = |f: &&Finding| f.code() != "lt:include:recursive";
                format!("{:?}", e.findings().iter().filter(own).collect::<Vec<_>>())
            };
            assert_eq!(of(a), of(b), "{at:?} {name}");
        }
    }
}

#[test]
fn what_is_wrong_with_a_library() {
    let d = folder("wrong");
    let put = |name: &str, t: &str| {
        std::fs::write(d.join(name), t).unwrap();
        d.join(name)
    };
    let none = d.join("none.lib");
    let e = Library::read(&none).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::FileNotFound, "{e}");
    assert!(e.to_string().contains("none.lib"), "{e}");
    let two = put(
        "two.lib",
        ".lib one\n.param a=1\n.endl one\n.lib two\n.param a=2\n.endl two\n",
    );
    let e = Library::read_all(&[&two, &none]).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::FileNotFound, "{e}");
    assert_eq!(Library::read(&d).unwrap_err().kind(), ErrorKind::Io);

    // sections
    let e = Library::read_section(&two, "three").unwrap_err();
    assert_eq!(
        (e.kind(), e.code()),
        (ErrorKind::Unresolved, "lt:lib:section-missing")
    );
    assert!(
        e.findings()[0].file().unwrap().ends_with("two.lib"),
        "{e:?}"
    );
    let value = |s: &str| {
        let lib = Library::read_section(&two, s).unwrap();
        let c = Circuit::options().library(&lib);
        let c = c.from_text("* t\nI1 0 a 1\nR1 a 0 {a}\n.op\n.end").unwrap();
        c.run(&Run::new()).unwrap().step().value("V(a)")
    };
    assert_eq!((value("one"), value("two")), (Some(1.0), Some(2.0)));

    // an error that every circuit has: at once, with its place
    let open = put("open.lib", "* l\n.param a=1\n.include deeper.lib\n");
    put("deeper.lib", "* l\n.subckt x a b\nR1 a b 1\n");
    let e = Library::read(&open).unwrap_err();
    let f = &e.findings()[0];
    assert_eq!(
        (e.kind(), e.code()),
        (ErrorKind::Syntax, "syntax:subckt-unterminated")
    );
    assert!(
        f.file().unwrap().ends_with("deeper.lib") && f.line().is_some(),
        "{e:?}"
    );

    // `.end` where `.ends` belongs: the library is read
    let ended = put("ended.lib", "* l\n.subckt x a b\nR1 a b 1\n.end\n");
    let c = Circuit::options().library(&Library::read(&ended).unwrap());
    let c = c.from_text("* t\nI1 0 a 1\nX1 a 0 x\n.op\n.end").unwrap();
    let v = c.run(&Run::new()).unwrap().step().value("V(a)");
    assert_eq!(v, Some(1.0));

    // others are those of the circuit, as with the card
    let lost = put("lost.lib", "* l\n.param a=1\n.include nowhere.lib\n");
    let wrong = put(
        "wrong.lib",
        "* l\n\n.model d1 d(is=)\n.subckt x a b\nR1 a b {1+*2}\nQ1 a b\n.ends\n",
    );
    let secret = put("secret.lib", "<Binary File>\n\x01\x02\x03");
    for (file, line) in [(lost, Some(3)), (wrong, None), (secret, None)] {
        let lib = Library::read(&file).unwrap();
        let text = |first: &str| format!("* t\n{first}\nV1 a 0 1\nX1 a 0 x\n.op\n.end\n");
        let run = |c: Result<Circuit, Error>| c.and_then(|c| c.run(&Run::new())).unwrap_err();
        let kept = run(Circuit::options().library(&lib).from_text(text("*")));
        let typed = run(Circuit::from_text(text(&format!(
            ".include {}",
            file.display()
        ))));
        println!("{kept:?}\n{typed:?}\n");
        let places = |e: &Error| {
            let of = |f: &Finding| {
                (
                    f.kind(),
                    f.code().to_string(),
                    f.file().map(PathBuf::from),
                    f.line(),
                )
            };
            e.findings().iter().map(of).collect::<Vec<_>>()
        };
        assert_eq!(places(&kept), places(&typed), "{file:?}");
        if let Some(n) = line {
            assert_eq!(kept.kind(), ErrorKind::FileNotFound);
            assert_eq!(kept.findings()[0].line(), Some(n));
        }
    }
}

/// Reading, using and freeing a library with deep nesting does not end the process.
#[test]
fn a_deep_library() {
    let d = folder("deep");
    let put = |n: usize, t: String| {
        let p = d.join(format!("deep{n}.lib"));
        std::fs::write(&p, t).unwrap();
        p
    };
    let blocks = |n| {
        let (a, b) = (".if {1}\n".repeat(n), ".endif\n".repeat(n));
        format!(
            "*?@ start simplis\n.subckt used a b\nR1 a b 1k\n.ends\n.subckt deep a b\n{a}R1 a b 1k\n{b}.ends\n"
        )
    };
    let brackets = |n| {
        let (a, b) = ("(".repeat(n), ")".repeat(n));
        format!(
            "* l\n.subckt used a b\nR1 a b 1k\n.ends\n.subckt deep a b\nR1 a b {{{a}1k{b}}}\n.ends\n"
        )
    };
    let nesting = |e: &Error| (e.kind(), e.code()) == (ErrorKind::Unsupported, "fs:nesting");
    for (what, make) in [
        ("if", &blocks as &dyn Fn(usize) -> String),
        ("()", &brackets),
    ] {
        for n in [30, 800, 3_500, 100_000] {
            let file = put(n, make(n));
            let card = format!(".include {}", file.display());
            let end = |part: &str, how: bool| {
                small(|| {
                    let o = Circuit::options();
                    let text =
                        |first: &str| format!("* t\n{first}\nI1 0 a 1\nX1 a 0 {part}\n.op\n.end");
                    let c = if how {
                        Library::read(&file).and_then(|l| o.library(&l).from_text(text("*")))
                    } else {
                        o.from_text(text(&card))
                    };
                    match c.and_then(|c| c.run(&Run::new())) {
                        Ok(o) => format!("{:?}", o.step().value("V(a)")),
                        Err(e) if nesting(&e) => "nesting".into(),
                        Err(e) => format!("{:?} {}", e.kind(), e.code()),
                    }
                })
            };
            for part in ["used", "deep"] {
                let (kept, typed) = (end(part, true), end(part, false));
                println!("{what} {n} {part}: {kept} / {typed}");
                assert_eq!(kept, typed, "{what} {n} {part}");
                assert!(n > 800 || kept != "nesting", "{what} {n} {part}");
            }
        }
    }
}
