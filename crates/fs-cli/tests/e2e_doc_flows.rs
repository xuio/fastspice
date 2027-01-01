//! The examples of the user guide's chapter 10 (`docs/examples/flows`) run with this build and
//! give what the guide says.

use std::path::{Path, PathBuf};
use std::process::Command;

use fs_spec::OutputTimeout as _;

struct Dir(PathBuf);

impl Dir {
    /// A copy of the examples, so that no output lands in the source tree.
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-flows-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        let top: &Path = &fs_spec::manifest_dir!().join("../..");
        // the same places as in the repository: link.cir names a file of the tests
        for part in ["docs/examples/flows", "tests/decks/ibis"] {
            std::fs::create_dir_all(d.join(part)).unwrap();
            for f in std::fs::read_dir(top.join(part)).unwrap() {
                let f = f.unwrap().path();
                std::fs::copy(&f, d.join(part).join(f.file_name().unwrap())).unwrap();
            }
        }
        Dir(d)
    }
    fn run(&self, want: i32, args: &str) -> String {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(args.split_whitespace())
            .current_dir(self.0.join("docs/examples/flows"))
            .output_timeout()
            .unwrap();
        let (out, err) = (
            String::from_utf8(o.stdout).unwrap(),
            String::from_utf8(o.stderr).unwrap(),
        );
        assert_eq!(o.status.code(), Some(want), "{args}\n{out}{err}");
        out + &err
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

#[test]
fn converter_with_a_file_of_its_leads() {
    let d = Dir::new("stage");
    d.run(0, "-b lead_make.cir --snp --no-ltspice-lib");
    d.run(0, "analyze sparam lead_make.s2p --at 100meg --fail");
    let s = d.run(0, "-b stage.cir --no-ltspice-lib");
    assert!(s.contains("0 failed"), "{s}");
}

/// Guide 5.7, "Impedance along a line".
#[test]
fn trace_with_a_narrow_stretch_and_a_via() {
    let d = Dir::new("trace");
    let s = d.run(
        9,
        "analyze sparam trace.cir --tdr 1,tol=10%,er=4 --fail --no-ltspice-lib",
    );
    assert!(s.contains("outside the tolerance at 2 place(s)"), "{s}");
}

#[test]
fn coupled_traces() {
    let s = Dir::new("pair").run(0, "-b pair.cir --no-ltspice-lib");
    assert!(s.contains("0 failed"), "{s}");
}

#[test]
fn link_with_ibis_parts() {
    let d = Dir::new("link");
    d.run(0, "ibis check ../../../tests/decks/ibis/link.ibs --fail");
    d.run(0, "-b link.cir --jobs 2 --no-ltspice-lib");
    d.run(
        0,
        "analyze eye link.raw V(x2.die) --freq 1.6g --from 5n --mask rx.mask",
    );
}

#[test]
fn accuracy_of_a_current_sensor() {
    let d = Dir::new("sense");
    let s = d.run(7, "tol sense.toml --no-ltspice-lib");
    assert!(s.contains("YIELD"), "{s}");
    let s = d.run(7, "tol sense_net.toml --no-ltspice-lib");
    assert!(s.contains("zero drift"), "{s}");
    // the output stops 50 mV below the lowest supply of 2.4 V
    let low = s.split("worst found, smallest: ").nth(1).unwrap();
    let low: f64 = low.split_whitespace().next().unwrap().parse().unwrap();
    assert!((low - 2.35).abs() < 1e-3, "{low}\n{s}");
}
