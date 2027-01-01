//! A model library that was read before (`Opts::library`): the results of runs, bit for bit,
//! and the time per circuit.

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use fs_cli::job::{Control, JobRequest, Opts, VectorSel, run_job};
use fs_front::Library;

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn dir(tag: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("fs-e2e-library-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

/// `n` made-up parts.
fn parts(n: usize) -> String {
    let mut s = String::from("* made-up parts\n");
    for k in 0..n {
        writeln!(
            s,
            ".subckt part{k} d g s\nM1 d g s s m\nR1 g s {}\n.model m vdmos(vto={} kp={} rd=1m rs=1m cgs=1n is=1e-12)\n.ends part{k}",
            1000 + k,
            1.0 + k as f64 * 1e-3,
            5 + k % 40
        )
        .unwrap();
    }
    s
}

fn run(path: &Path, text: &str, library: Option<&Library>) -> String {
    let mut o = Opts {
        library: library.cloned(),
        ..Opts::default()
    };
    o.swaps.text = Some(text.as_bytes().into());
    let req = JobRequest {
        vectors: VectorSel::All,
        ..JobRequest::default()
    };
    match run_job(path, &o, &req, Control::default()) {
        Ok(o) => {
            let mut s = format!("{:?} {:?}", o.warnings, o.meas_diags);
            for p in &o.steps {
                write!(
                    s,
                    "{:?} {:?} {:?} {:?}",
                    p.values, p.meas, p.vectors, p.messages
                )
                .unwrap();
            }
            s
        }
        Err(e) => format!("{e:?}"),
    }
}

const RUNS: [&str; 6] = [
    ".op",
    ".dc Vg 0 5 0.1",
    ".ac dec 5 1k 1meg",
    ".tran 10u\n.meas tran m max V(d)",
    ".op\n.step param x 1 3 1",
    ".op\n.model part1 d",
];

#[test]
fn runs_with_a_kept_library_give_the_same_bits() {
    let d = dir("bits");
    std::fs::write(d.0.join("parts.lib"), parts(200)).unwrap();
    let library = Library::read(d.0.join("parts.lib")).unwrap();
    let path = d.0.join("deck.cir");
    for (k, cards) in RUNS.iter().enumerate() {
        for part in [k, 199 - k, 777] {
            let text = |first: &str| {
                format!(
                    "* t\n{first}\n.param x=2\nVd s 0 12\nRd s d {{x}}\nVg g 0 SINE(3 1 100k) AC 1\nX1 d g 0 part{part}\n{cards}\n.end\n"
                )
            };
            let fresh = run(&path, &text(".include parts.lib"), None);
            assert_eq!(run(&path, &text("*"), Some(&library)), fresh, "{cards}");
            assert_eq!(part == 777, fresh.contains("unresolved"), "{fresh}");
        }
    }
}

/// `cargo test --release -p fs-cli --test e2e_library -- --ignored --nocapture`
#[test]
#[ignore = "a measurement"]
fn time_per_circuit() {
    let d = dir("time");
    let path = d.0.join("deck.cir");
    let models = (0..3000).fold(String::new(), |s, k| {
        s + &format!(".model part{k} d(is={k}e-15 n=1.0{k} rs=0.01 cjo=1p vj=0.7 m=0.4 tt=5n bv=100 ibv=1u)\n")
    });
    let x = "X1 d g 0 part";
    for (name, lib, n, part) in [
        ("2 subcircuits", parts(2), 2, x),
        ("3000 subcircuits", parts(3000), 3000, x),
        (
            "3000 subcircuits, PSpice",
            format!("* PSpice\n{}", parts(3000)),
            3000,
            x,
        ),
        ("3000 models", models, 3000, "Rg g 0 1\nD1 d 0 part"),
    ] {
        let file = d.0.join("parts.lib");
        std::fs::write(&file, &lib).unwrap();
        let at = Instant::now();
        let library = Library::read(&file).unwrap();
        let read = at.elapsed().as_secs_f64() * 1e6;
        println!("{name}, {} bytes: read once {read:.0} us", lib.len());
        for own in ["", ".model own d\n"] {
            for (how, first, l) in [
                ("fresh", ".include parts.lib", None),
                ("kept", "*", Some(&library)),
            ] {
                for threads in [1, 6] {
                    let runs = if n > 2 && l.is_none() { 200 } else { 3000 };
                    let at = Instant::now();
                    std::thread::scope(|s| {
                        for t in 0..threads {
                            let path = &path;
                            s.spawn(move || {
                                for k in 0..runs {
                                    let p = (k * 7 + t * 500) % n;
                                    let text = format!("* t\n{first}\n{own}Vd d 0 0.5\nVg g 0 3\n{part}{p}\n.op\n.end\n");
                                    std::hint::black_box(run(path, &text, l));
                                }
                            });
                        }
                    });
                    let us = at.elapsed().as_secs_f64() * 1e6 / runs as f64;
                    println!(
                        "  {how}, {} own model, {threads} threads: {us:.1} us per circuit and thread",
                        own.len().min(1)
                    );
                }
            }
        }
    }
}
