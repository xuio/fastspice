use super::*;

fn load(net: &str) -> Circuit {
    let dir = fs_spec::tempdir::TempDir::new("fs-pwl-test");
    let p = dir.path().join("t.net");
    std::fs::write(&p, net).unwrap();
    let deck = fs_front::load(&p, &fs_front::FrontOptions::default()).unwrap();
    assert!(!deck.has_errors(), "{}", deck.render_diagnostics());
    deck.circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone)
        .unwrap()
}

fn get<'a>(c: &Circuit, cc: &'a CircuitClass, name: &str) -> &'a InstClass {
    let k = c.instances.iter().position(|i| i.name == name).unwrap();
    &cc.insts[k]
}

/// One B source per expression, each driving its own node read by a resistor-loaded switch so
/// it is not an observer.
fn expr_case(e: &str) -> InstClass {
    let net = format!(
        "* t\nV1 a 0 1\nV2 b 0 2\nR1 a b 1k\nB1 o 0 V={e}\nS1 a b o 0 SWX\n.model SWX SW(Ron=1 Roff=1meg Vt=0.5)\n.tran 1u\n.end\n"
    );
    let c = load(&net);
    let cc = classify(&c);
    get(&c, &cc, "b1").clone()
}

#[test]
fn pwl_expressions_are_exact() {
    for (e, corners) in [
        ("if(V(a)>1, 2*V(b), 0)", 1),
        ("limit(V(a),0,1)*u(V(b))", 3),
        ("min(V(a),V(b))+abs(V(a)-V(b))", 2),
        ("table(V(a),0,0,1,1,2,4)", 3),
        ("V(a)*sin(6.28*time)", 0),
        ("u(V(a))*V(b)", 1),
        ("V(a)/(1+u(V(b)))", 1),
        ("exp(u(V(a)))", 1),
        ("if(V(a)>0.5 & V(b)<1, 1, 0)", 2),
    ] {
        let ic = expr_case(e);
        assert_eq!(ic.class, Class::Exact, "{e}: {:?}", ic.reasons);
        assert_eq!(ic.corners, corners, "{e}");
    }
}

#[test]
fn single_input_smooth_is_fit_1d() {
    for (e, idiom) in [
        ("tanh(V(a,b))", "tanh(affine)"),
        ("exp(V(a))+V(b)", "exp(affine)"),
        ("V(a)**2", "pow(affine,const)"),
        ("if(V(b)>1, sqrt(V(a)), 0)", "sqrt(affine)"),
    ] {
        let ic = expr_case(e);
        assert_eq!(ic.class, Class::Fit1D, "{e}: {:?}", ic.reasons);
        assert!(
            ic.reasons.iter().any(|r| r.idiom == idiom),
            "{e}: {:?}",
            ic.reasons
        );
    }
}

#[test]
fn multi_input_smooth_is_nonlinear() {
    for (e, idiom) in [
        ("V(a)*V(b)", "mul(affine,affine)"),
        ("V(a)/V(b)", "div(affine,affine)"),
        ("exp(V(a))*V(b)", "mul(pwl,affine)"),
        ("exp(V(a)*time)", "exp(affine)"),
        ("delay(V(a),1u)", "delay(affine,const)"),
    ] {
        let ic = expr_case(e);
        assert_eq!(ic.class, Class::Nonlinear, "{e}: {:?}", ic.reasons);
        assert!(
            ic.reasons.iter().any(|r| r.idiom == idiom),
            "{e}: {:?}",
            ic.reasons
        );
    }
}

#[test]
fn devices_and_observers() {
    let c = load(
        "* t
V1 in 0 PULSE(0 1 0 1n 1n 1u 2u)
R1 in out 1k
C1 out 0 1n
B1 ctl 0 V=if(V(out)>0.5, 1, 0)
S1 out 0 ctl 0 SWX
S2 out 0 ctl 0 SWS
.model SWX SW(Ron=1 Roff=1meg Vt=0.5 Vh=0.1)
.model SWS SW(Ron=1 Roff=1meg Vt=0.5 Vh=-0.1)
B2 p 0 V=V(out)*I(R1)
Rp p 0 1meg
B3 q 0 V=V(p)*2
D1 out 0 DX
.model DX D(Is=1e-14 Cjo=1p)
M1 out ctl 0 0 NM
.model NM NMOS(Kp=1m Vto=1)
.tran 1u
.end
",
    );
    let cc = classify(&c);
    let g = |n: &str| get(&c, &cc, n);
    assert_eq!(g("r1").class, Class::Exact);
    assert_eq!(g("b1").class, Class::Exact);
    assert_eq!(g("s1").class, Class::Exact);
    assert_eq!(g("s1").corners, 2);
    assert_eq!(g("s2").class, Class::Fit1D);
    assert_eq!(g("d1").class, Class::Fit1D);
    assert_eq!(g("d1").corners, DIODE_IV_CORNERS + DIODE_QV_CORNERS);
    assert_eq!(g("m1").class, Class::FitDevice);
    assert_eq!(g("b2").class, Class::Observer);
    assert_eq!(g("b2").intrinsic, Class::Nonlinear);
    assert_eq!(g("rp").class, Class::Observer);
    assert_eq!(g("b3").class, Class::Observer);
    assert!(!cc.pwl_after_1d());
    assert!(cc.pwl_after_device());
}
