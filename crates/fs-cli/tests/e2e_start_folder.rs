//! A study gives the same wherever the program is started: the examples of `docs/examples` from
//! the folder above and from their own one, with the same journal, byte for byte, which goes on from
//! either; model files next to the study, next to the deck and with a full path.

use std::path::{Path, PathBuf};
use std::process::Command;

use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use serde_json::Value as Json;

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for f in std::fs::read_dir(from).unwrap() {
        let f = f.unwrap().path();
        std::fs::copy(&f, to.join(f.file_name().unwrap())).unwrap();
    }
}

/// `fastspice ARGS` from the folder `at`: exit code, stdout, stderr.
fn run(at: &Path, args: &str) -> (i32, String, String) {
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(args.split_whitespace())
        .arg("--no-ltspice-lib")
        .current_dir(at)
        .output_timeout()
        .unwrap();
    let s = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (o.status.code().unwrap_or(-1), s(o.stdout), s(o.stderr))
}

fn get(p: PathBuf) -> String {
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Runs the study `dir/name.toml` once from `top` and once from its own folder, each in a copy, and
/// then goes on with the first journal from the other folder.
fn both(kind: &str, dir: &str, name: &str, args: &str) {
    let (a, b) = (TempDir::new("startfolder"), TempDir::new("startfolder"));
    let source = fs_spec::manifest_dir!().join("../..").join(dir);
    let own = |d: &TempDir| d.path().join(dir);
    copy(&source, &own(&a));
    copy(&source, &own(&b));
    let from_top = run(a.path(), &format!("{kind} {dir}/{name}.toml {args}"));
    let from_own = run(&own(&b), &format!("{kind} {name}.toml {args}"));
    let what = format!("{dir}/{name}");
    assert!([0, 7].contains(&from_top.0), "{what}: {from_top:?}");
    // the report names output files as seen from the folder of the start
    assert_eq!(
        (from_top.0, from_top.1.replace(&format!("{dir}/"), "")),
        (from_own.0, from_own.1),
        "{what}"
    );
    let journal = |d: &TempDir| get(own(d).join(format!("{name}.runs.jsonl")));
    let first = journal(&a);
    assert!(first == journal(&b), "{what}: the journals differ");
    // cut in the middle, then on from its own folder
    let cut = first.len() / 2;
    std::fs::write(
        own(&a).join(format!("{name}.runs.jsonl")),
        &first.as_bytes()[..cut],
    )
    .unwrap();
    let (code, _, err) = run(&own(&a), &format!("{kind} {name}.toml {args}"));
    assert_eq!(code, from_top.0, "{what}: {err}");
    assert!(
        first == journal(&a),
        "{what}: the journal went on differently"
    );
}

#[test]
fn optimizer_examples() {
    for name in [
        "adjust",
        "buck_filter",
        "divider",
        "lowpass",
        "parts",
        "pdn",
    ] {
        both("opt", "docs/examples/opt", name, "--jobs 2");
    }
}

#[test]
fn tolerance_examples() {
    for name in ["bandpass", "polarity", "regulator"] {
        both(
            "tol",
            "docs/examples/tol",
            name,
            "--jobs 2 --starts 1 --runs 60",
        );
    }
    for name in ["sense", "sense_net"] {
        both(
            "tol",
            "docs/examples/flows",
            name,
            "--jobs 2 --starts 1 --runs 60",
        );
    }
}

#[test]
fn emc_examples() {
    for name in ["buck_input", "converter", "sensor", "usb_device"] {
        both("emc", "docs/examples/emc", name, "--jobs 2");
    }
}

/// The decks of the guide's chapter 10; their outputs land beside them.
#[test]
fn decks_of_the_flows() {
    let d = TempDir::new("startfolder");
    let top = fs_spec::manifest_dir!().join("../..");
    for part in ["docs/examples/flows", "tests/decks/ibis"] {
        copy(&top.join(part), &d.path().join(part));
    }
    let f = "docs/examples/flows";
    for args in [
        "-b @/lead_make.cir --snp",
        "analyze sparam @/lead_make.s2p --at 100meg --fail",
        "-b @/stage.cir",
        "-b @/pair.cir",
        "ibis check tests/decks/ibis/link.ibs --fail",
        "-b @/link.cir --jobs 2",
        "analyze eye @/link.raw V(x2.die) --freq 1.6g --from 5n --mask @/rx.mask",
    ] {
        let args = args.replace('@', f);
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(args.split_whitespace())
            .current_dir(d.path())
            .output_timeout()
            .unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(o.status.success(), "{args}\n{err}");
    }
    for made in ["lead_make.s2p", "stage.raw", "pair.log", "link.raw"] {
        assert!(d.path().join(f).join(made).exists(), "{made}");
    }
}

const DECK: &str = "* clamp\nV1 in 0 5\nR1 in out 10k\nR2 out 0 10k\nD1 out k dm\nR3 k 0 100k\n\
                    .model dm D(IS=1e-14)\n.tran 1u\n.meas tran vout find V(out) at 0.5u\n.end\n";
const LOW: &str = ".model low D(IS=1e-9)\n";

fn put(d: &Path, name: &str, text: &str) {
    let p = d.join(name);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn study(deck: &str, file: &str) -> String {
    format!(
        "deck = '{deck}'\nruns = 10\n[tolerance]\n\"R*\" = \"1%\"\n[goal]\nvout = {{ min = 0.1 }}\n\
         [alternative.D1]\nlow = {{ model = \"low\", file = '{file}' }}\n"
    )
}

/// Where the model file may lie, from three folders each; what `--deck` and `--run` make of it.
#[test]
fn model_files_of_a_study() {
    let full = TempDir::new("startfolder");
    put(full.path(), "full.lib", LOW);
    let full = full.path().join("full.lib").display().to_string();
    // deck and file as the study names them, where the file is, its `.lib` card after --deck
    let cases = [
        ("a.cir", "d.lib", "p/st/d.lib", Some("d.lib")),
        ("a.cir", "lib/d.lib", "p/st/lib/d.lib", Some("lib/d.lib")),
        ("a.cir", "LIB\\D.lib", "p/st/lib/d.lib", Some("lib/d.lib")),
        ("a.cir", "../d.lib", "p/d.lib", None),
        // next to the study, not to the deck; next to the deck, as its own cards would find it
        ("../decks/a.cir", "d.lib", "p/st/d.lib", None),
        ("../decks/a.cir", "d.lib", "p/decks/d.lib", Some("d.lib")),
        ("a.cir", &full, "", None),
    ];
    for (deck, file, place, card) in cases {
        let what = format!("{deck} {file} at {place}");
        let mut journals = Vec::new();
        for (at, path) in [("", "p/st/"), ("p/st", ""), ("p/other", "../st/")] {
            let d = TempDir::new("startfolder");
            let (top, st) = (d.path(), d.path().join("p/st"));
            put(top, "p/other/x", "");
            put(&st, "s.toml", &study(deck, file));
            put(&st, deck, DECK);
            if !place.is_empty() {
                put(top, place, LOW);
            }
            let tol = |args: &str| {
                run(
                    &top.join(at),
                    &format!("tol {path}s.toml --starts 1 --jobs 2 {args}"),
                )
            };
            let (code, out, err) = tol("");
            assert!(
                code == 0 && out.contains("D1=low"),
                "{what} from {at}: {out}{err}"
            );
            let text = get(st.join("s.runs.jsonl"));
            let k = (text.lines().skip(1))
                .map(|l| serde_json::from_str::<Json>(l).unwrap())
                .find(|r| r["alternative"] == "D1=low")
                .unwrap()["run"]
                .as_u64()
                .unwrap();
            for flag in ["--run", "--print", "--deck"] {
                let (code, out, err) = tol(&format!("{flag} {k}"));
                assert_eq!(code, 0, "{what} from {at} {flag}: {out}{err}");
            }
            assert!(
                st.join(format!("s.run{k}.raw")).exists(),
                "{what} from {at}"
            );
            let new = st.join(deck).with_file_name(format!("s.run{k}.cir"));
            let typed = get(new.clone());
            if let Some(card) = card {
                assert!(
                    typed.contains(&format!(".lib \"{card}\"")),
                    "{what}: {typed}"
                );
            }
            let (code, _, err) = run(Path::new("/"), &format!("-b {}", new.display()));
            assert_eq!(code, 0, "{what} from {at}: {err}");
            journals.push(text);
        }
        assert!(journals.iter().all(|j| *j == journals[0]), "{what}");
    }
}

/// `[alternative]` in the tolerance check of the optimizer.
#[test]
fn the_check_of_a_design_finds_the_file() {
    let toml = "deck = \"a.cir\"\nruns = 10\n[param]\nR2 = { min = \"9k\", max = \"12k\", series = \"E24\" }\n\
                [goal]\nvout = { min = 0.1 }\n[tolerance]\n\"R*\" = \"1%\"\n\
                [alternative.D1]\nlow = { model = \"low\", file = \"d.lib\" }\n";
    let mut said = Vec::new();
    for (at, path) in [("", "st/"), ("st", "")] {
        let d = TempDir::new("startfolder");
        for (n, t) in [("a.cir", DECK), ("d.lib", LOW), ("s.toml", toml)] {
            put(&d.path().join("st"), n, t);
        }
        let (code, out, err) = run(&d.path().join(at), &format!("opt {path}s.toml --jobs 2"));
        assert!(
            code == 0 && out.contains("D1=low"),
            "from {at}: {code} {out}{err}"
        );
        said.push(out.replace("st/", ""));
    }
    assert_eq!(said[0], said[1]);
}
