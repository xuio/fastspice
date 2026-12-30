//! A folder with a board (`b.cir`) and its plan (`a.toml`) for the tests of `fastspice emc`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use fs_spec::OutputTimeout as _;
use serde_json::Value as Json;

pub struct Dir(pub PathBuf);

impl Dir {
    pub fn new(name: &str, deck: &str, plan: &str) -> Dir {
        // tests of one file run side by side and may use the same name
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("fs-emce-{name}-{}-{seq}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("b.cir"), deck).unwrap();
        std::fs::write(d.join("a.toml"), plan).unwrap();
        Dir(d)
    }
    pub fn emc(&self, args: &str) -> (i32, String, String) {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["emc", "a.toml", "--no-ltspice-lib"])
            .args(args.split_whitespace())
            .current_dir(&self.0)
            .output_timeout()
            .unwrap();
        let s = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (o.status.code().unwrap_or(-1), s(o.stdout), s(o.stderr))
    }
    pub fn json(&self) -> (i32, Json) {
        let (code, out, err) = self.emc("--json");
        let j = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
        (code, j)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

pub fn run(name: &str, deck: &str, plan: &str) -> (i32, Json) {
    Dir::new(name, deck, plan).json()
}

pub fn at<'a>(row: &'a Json, key: &str) -> &'a str {
    let l = row["at"].as_array().unwrap();
    (l.iter().find(|p| p[0] == key)).map_or("", |p| p[1].as_str().unwrap())
}

pub fn near(a: f64, b: f64, tol: f64, what: &str) {
    assert!((a - b).abs() <= tol, "{what}: {a:.2} against {b:.2}");
}
