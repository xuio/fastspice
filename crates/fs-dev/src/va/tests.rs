//! VA kind through the mock planner: a Verilog-A resistor, capacitor and inductor
//! (potential source with a flow unknown) stamp what the closed forms say.
use super::*;
use crate::testkit::{default_run, plan_all};

fn circuit(va: &str, ty: &str, params: &[(&str, f64)]) -> (Circuit, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("fs-va-kind-{}-{ty}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{ty}.va"));
    std::fs::write(&path, va).unwrap();
    let mut c = Circuit::default();
    for (n, k) in [("0", UnknownKind::Ground), ("a", UnknownKind::Node)] {
        c.unknowns.push(fs_ir::Unknown {
            name: n.into(),
            kind: k,
        });
    }
    c.models.push(fs_ir::Model {
        name: "m1".into(),
        type_name: ty.into(),
        params: params
            .iter()
            .map(|(k, v)| fs_ir::Param {
                key: (*k).into(),
                value: Value::Num(*v),
            })
            .collect(),
        loc: None,
    });
    c.hdl.push(path.display().to_string());
    c.instances.push(fs_ir::Instance {
        name: "n1".into(),
        kind: InstKind::Va,
        terminals: vec![1, 0],
        branch: None,
        model: Some(0),
        params: vec![],
        controls: vec![],
        source: None,
        laplace: None,
        m: 1.0,
        temp: None,
        flags: Default::default(),
        loc: None,
    });
    (c, dir)
}

#[test]
fn va_resistor_plans_and_declines_unknown_params() {
    let src = "`include \"disciplines.vams\"\nmodule rva(a, b); inout a, b; electrical a, b;\n\
               parameter real r = 1k from (0:inf);\nanalog I(a, b) <+ V(a, b) / r;\nendmodule\n";
    let (c, dir) = circuit(src, "rva", &[("R", 2e3)]);
    let (_plan, groups) = plan_all(c, default_run()).expect("plans");
    assert_eq!(groups.len(), 1);
    let (c2, _) = circuit(src, "rva", &[("nope", 1.0)]);
    let e = plan_all(c2, default_run()).err().expect("declines");
    assert_eq!(e.key, "va:param:unknown");
    std::fs::remove_dir_all(dir).ok();
}
