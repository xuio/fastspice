//! BJT substrate limiting without ISS (bjt): with ISS = CJS = 0 the
//! substrate junction does not exist, so where the substrate node sits must not matter. Before,
//! `pnjlim` limited vsub against the 50 V fallback vcrit: an NPN whose collector sits ~90 V
//! below its grounded substrate crawled ~0.2 V per iteration and reported noncon at a converged
//! x, so every timestep ran into the iteration limit (a corpus deck: 626k points, 19 s vs
//! LTspice 0.077 s). The same circuit with the substrate tied to the collector (vsub = 0) is the
//! reference: identical step count, iteration count and waveform.

mod common;
use fs_spec::OutputTimeout as _;
use std::process::Command;

use fs_out::plot::Column;
use fs_out::raw::read_raw;

fn deck(sub: &str) -> String {
    format!(
        "* NPN biased near -100 V, substrate node {sub}\n\
         VEE vee 0 -110\n\
         VCC vcc 0 -90\n\
         V1 in 0 SINE(-100 0.5 10k)\n\
         R1 in b 1k\n\
         Q1 c b e {sub} N1\n\
         RC vcc c 2k\n\
         RE e vee 4.7k\n\
         .model N1 NPN(BF=100 CJC=2p CJE=3p TF=0.3n VAF=50)\n\
         .tran 0.3m\n\
         .end\n"
    )
}

fn run(sub: &str) -> (serde_json::Value, Vec<f64>) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-bjtsub-{sub}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let net = dir.join("sub.net");
    std::fs::write(&net, deck(sub)).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&net)
        .arg("--stats")
        .arg("--raw-double")
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{sub}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stats: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("sub.stats.json")).unwrap()).unwrap();
    let raw = read_raw(&std::fs::read(net.with_extension("raw")).unwrap()).expect("our raw");
    let Some(Column::Real(vc)) = raw.plots[0].column("v(c)") else {
        panic!("{sub}: no v(c)")
    };
    let vc = vc.clone();
    std::fs::remove_dir_all(&dir).ok();
    (stats, vc)
}

#[test]
fn substrate_without_junction_is_inert() {
    let (s0, v0) = run("0");
    let (sc, vc) = run("c");
    for k in ["points", "iterations", "newton_failures"] {
        assert_eq!(s0[k], sc[k], "{k}: substrate at 0 vs tied to the collector");
    }
    assert_eq!(s0["newton_failures"], 0);
    assert_eq!(v0.len(), vc.len());
    let diff = v0.iter().zip(&vc).filter(|(a, b)| a != b).count();
    assert_eq!(diff, 0, "v(c) differs at {diff} points");
}
