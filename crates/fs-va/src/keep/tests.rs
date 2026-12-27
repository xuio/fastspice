use super::Keep;
use crate::interp::{Ctx, Instance, eval};
use crate::ir::Module;
use crate::{SourceMap, lower, parse_file};

fn compile(body: &str) -> Module {
    let s = format!(
        "`include \"disciplines.vams\"\nmodule m(a, b); inout a, b; electrical a, b;\n\
         parameter integer k = 1; parameter real r = 0;\nreal x, y; integer n, j;\n\
         analog begin\n{body}\nend endmodule\n"
    );
    let mut sm = SourceMap::default();
    let mut rd = |_: &str| Some(s.clone());
    let f = parse_file("t.va", &mut rd, &mut sm).unwrap_or_else(|d| panic!("{}", d.render(&sm)));
    lower::lower(&f, None).unwrap_or_else(|d| panic!("{}", d.render(&sm)))
}

/// Names of the kept values; `given`: parameter values.
fn kept(body: &str, given: &[(u32, f64)]) -> Vec<String> {
    let m = compile(body);
    let i = Instance::new(&m, given, 300.0).unwrap();
    i.keep
        .vals
        .iter()
        .map(|v| m.vars[v.0 as usize].name.clone())
        .collect()
}

#[test]
fn memory_is_found() {
    assert_eq!(kept("if (V(a,b) > x) x = V(a,b); I(a,b) <+ x;", &[]), ["x"]);
    assert_eq!(kept("n = n + 1; I(a,b) <+ n;", &[]), ["n"]);
    assert_eq!(kept("@(initial_step) x = 1; I(a,b) <+ x;", &[]), ["x"]);
    // assigned on one side of a solution-dependent branch only
    assert_eq!(kept("if (V(a,b) > 0) y = 1; I(a,b) <+ y;", &[]), ["y"]);
    // the loop may run zero times
    assert_eq!(
        kept(
            "for (j = 0; j < V(a,b); j = j + 1) y = j; I(a,b) <+ y;",
            &[]
        ),
        ["y"]
    );
    // the second pass reads what the first one left, but the first reads the old value
    assert_eq!(
        kept(
            "for (j = 0; j < 2; j = j + 1) begin x = y; y = j; end I(a,b) <+ x;",
            &[]
        ),
        ["y"]
    );
}

#[test]
fn models_without_memory_keep_nothing() {
    let none: [&str; 0] = [];
    assert_eq!(kept("x = V(a,b); y = x * x; I(a,b) <+ y;", &[]), none);
    assert_eq!(
        kept("if (V(a,b) > 0) x = 1; else x = 2; I(a,b) <+ x;", &[]),
        none
    );
    assert_eq!(
        kept("n = V(a,b) > 0 && V(a) > 1 || V(b) < 2; I(a,b) <+ n;", &[]),
        none
    );
    assert_eq!(
        kept("for (j = 0; j < 3; j = j + 1) x = j; I(a,b) <+ x;", &[]),
        none
    );
    // read but never assigned: a constant
    assert_eq!(kept("I(a,b) <+ x;", &[]), none);
    // parameters decide assignment and use alike
    let b = "if (r > 0) x = V(a,b) / r; if (k == 1) y = 2;\n\
             if (r > 0) I(a,b) <+ x; if (k == 1) I(a,b) <+ y;";
    assert_eq!(kept(b, &[]), none);
    assert_eq!(kept(b, &[(1, 5.0)]), none);
    // .. and differently
    let b = "if (r > 0) x = V(a,b) / r; else if (V(a,b) > 1) x = 3; I(a,b) <+ x;";
    assert_eq!(kept(b, &[(1, 5.0)]), none);
    assert_eq!(kept(b, &[(1, 0.0)]), ["x"]);
}

/// A trial evaluation starts from the given values, whatever another trial left; the derivative
/// of a kept value is 0.
#[test]
fn trials_start_from_the_given_values() {
    let m = compile("if (V(a,b) > x) x = V(a,b); I(a,b) <+ x;");
    let mut i = Instance::new(&m, &[], 300.0).unwrap();
    assert_ne!(i.keep, Keep::default());
    let none = |_: &str| None;
    let mut run = |v: f64, from: f64| {
        let x = [v, 0.0];
        let ctx = Ctx {
            x: &x,
            temperature: 300.0,
            abstime: 0.0,
            initial_step: false,
            final_step: false,
            analysis: &["tran"],
            simparam: &none,
        };
        i.start_from(&[from]);
        let o = eval(&m, &mut i, &ctx).unwrap();
        let g = o.get(&m, crate::ir::Out::JF(0, 0));
        (i.kept().next().unwrap(), g)
    };
    assert_eq!(run(5.0, 1.0), (5.0, 1.0));
    assert_eq!(run(0.5, 1.0), (1.0, 0.0));
}
