//! End to end: the warnings about nodes and model cards stand in the log once, in every analysis
//! (`.dc`, `.ac`, `.noise` had none), as LTspice 17.2.4 prints its own there.

mod common;

use common::try_run_text;

#[test]
fn model_warnings_once_in_every_analysis() {
    for a in [
        ".op",
        ".dc V1 0 0.1 0.05",
        ".dc temp 20 40 10",
        ".ac list 1k",
        ".noise V(c) V1 list 1k",
        ".tran 1u",
        ".ac list 1k\n.step param x list 1 2",
        ".dc V1 0 0.1 0.05\n.step param x list 1 2",
    ] {
        let text = format!(
            "* model warnings\nV1 a 0 DC 1 AC 1\nR1 a b 1k\nD1 b 0 dm\nD2 b 0 dm\nQ1 c b 0 qm\n\
             R2 a c 1k\nC1 c f 1n\nC2 f 0 1n\n.param x=1\nR9 a 0 {{x}}\n\
             .model dm D(Is=1e-14 N=0.05 Fc=0.97)\n.model qm NPN(Bf=100 Cjc=1p Fc=0.99999)\n{a}\n.end\n"
        );
        let r = try_run_text("modelwarn", &text, &[]).unwrap_or_else(|e| panic!("{a}: {e}"));
        for w in [
            "WARNING: Node F is floating.",
            "WARNING: Diode model dm: emission coefficient N=0.05",
            "WARNING: Diode model dm: coefficient FC=0.97",
            "WARNING: BJT model qm: coefficient FC=0.99999",
        ] {
            assert_eq!(r.log.matches(w).count(), 1, "{a}: {w}\n{}", r.log);
        }
    }
}
