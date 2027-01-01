//! Defaults of PSpice files that belong to a whole circuit (P10).

use fs_ir::{InstKind, Instance, Param, SrcLoc, Value};

/// Coils without `Rser` / `Rpar` have neither, where LTspice takes 1 mOhm and, in `.tran`, L*1e12.
/// `ideal`: LTspice's leak beside a held `IC=` is not there either.
/// `of`: does the card at this place belong to a file with ideal coils? Returns how many lost 1 mOhm.
pub fn ideal_coils(insts: &mut [Instance], of: impl Fn(SrcLoc) -> bool) -> usize {
    let mut n = 0;
    let coils = insts.iter_mut().filter(|i| i.kind == InstKind::Inductor);
    for i in coils.filter(|i| i.loc.is_some_and(&of)) {
        // (`rpar=0`: the device's mark for "no damping")
        let held = i.params.iter().any(|p| p.key == "ic");
        for key in ["rser", "rpar"].into_iter().chain(held.then_some("ideal")) {
            if !i.params.iter().any(|p| p.key == key) {
                n += usize::from(key == "rser");
                i.params.push(Param {
                    key: key.into(),
                    value: Value::Num(0.0),
                });
            }
        }
    }
    n
}
