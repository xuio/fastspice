//! FastSPICE from a Rust program (guide 8.4): `cargo run --release --example library`.

// (a project of its own names it in Cargo.toml: `fastspice = { package = "fs-cli", ... }`)
extern crate fs_cli as fastspice;

use fastspice::{Circuit, Error, Library, Run};

const BUCK: &str = "* 12 V to 5.9 V, 100 kHz
Vin vin 0 12
Vg gate 0 PULSE(0 5 0 100n 100n 4.9u 10u)
S1 vin sw gate 0 SWH
S2 sw 0 0 gate SWL
L1 sw out 100u Rser=50m
C1 out 0 10u
R1 out 0 5
Iload out 0 0
.model SWH SW(Ron=10m Roff=100meg Vt=2.5 Vh=0)
.model SWL SW(Ron=10m Roff=100meg Vt=-2.5 Vh=0)
.tran 0 50m 0 100n
.end";

const PARTS: &str = "* made-up parts
.subckt SMALL d g s
R1 d d1 80m
M1 d1 g s s m
.model m NMOS (VTO=2 KP=10)
.ends
.subckt LARGE d g s
R1 d d1 10m
M1 d1 g s s m
.model m NMOS (VTO=2 KP=80)
.ends
";

fn main() -> Result<(), Error> {
    // one circuit, many values, on 4 threads
    let c = Circuit::from_text(
        "* low pass\nV1 in 0 1 AC 1\nR1 in out 1k\nC1 out 0 1n\n.ac list 100k\n.end",
    )?;
    let runs: Vec<Run> = (1..=5)
        .map(|k| Run::new().set("C1", 1e-9 * f64::from(k)))
        .collect();
    for (k, r) in c.run_many(&runs, 4, |_, _| ()).into_iter().enumerate() {
        let out = r?;
        let gain = out.step().complex("V(out)").and_then(|v| v.first());
        println!("{} nF: {:.2} dB", k + 1, gain.map_or(f64::NAN, |v| v.db()));
    }

    // many circuits with parts from one file, which is read once; they have no .include card of it
    let file = std::env::temp_dir().join(format!("fastspice-example-{}.lib", std::process::id()));
    std::fs::write(&file, PARTS).expect("the folder for temporary files");
    let lib = Library::read(&file);
    std::fs::remove_file(&file).ok();
    let lib = lib?;
    for part in ["SMALL", "LARGE"] {
        let c = Circuit::options().library(&lib).from_text(format!(
            "* one part\nVds d 0 0.1\nVgs g 0 10\nX1 d g 0 {part}\n.op\n.end"
        ))?;
        let amps = c.run(&Run::new())?.step().value("I(Vds)");
        println!("{part}: {:.3} A", amps.map_or(f64::NAN, |i| -i));
    }

    // a converter settles once; the load steps go on from there
    let settled = Circuit::from_text(BUCK)?.settle(&Run::new())?;
    println!("settled at {:.3} ms", settled.time() * 1e3);
    for amps in ["0.5", "1", "1.5"] {
        let wave = format!("PULSE(0 {amps} 10u 100n 100n 1)");
        let (out, _end) = settled.run(&Run::new().duration(200e-6).source("Iload", &wave))?;
        let v = out.step().real("V(out)").unwrap_or_default();
        let low = v.iter().copied().min_by(f64::total_cmp);
        println!("{amps} A more: lowest {:.3} V", low.unwrap_or(f64::NAN));
    }
    Ok(())
}
