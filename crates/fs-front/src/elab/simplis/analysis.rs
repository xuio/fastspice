//! The analysis cards of a SIMPLIS main file: `.POP` with a logic
//! part as its trigger, and the options that belong to it.

use fs_ir::{Circuit, InstKind, Param, SrcLoc, Value};

use super::Keys;
use crate::Severity;
use crate::elab::{Elab, LErr, decline, err};
use crate::lex::kv;

/// Words that switch off what is not there: the card means the same without them.
const OFF: [&str; 7] = [
    "analysis_id=no_analysis_id",
    "ppt_early_stop_gate=none",
    "ppt_auto_max_period=no",
    "ppt_stop_time=0",
    "ppt_stop_time=0.0",
    "early_stop_analysis_gate=none",
    "early_start_saving_data_gate=none",
];

/// Options that say what is written or kept beside the result, or when a run is given up.
const UNUSED: [&str; 10] = [
    "psp_npt",
    "psp_start",
    "psp_end",
    "pop_showdata",
    "pop_use_tran_snapshot",
    "snapshot_intvl",
    "snapshot_npt",
    "min_avg_topology_dur",
    "avg_topology_dur_measurement_window",
    "no_forced_data",
];

/// The options of `.POP`, which may stand before or after it.
#[derive(Default)]
pub(in crate::elab) struct PopOptions {
    tol: Option<f64>,
    passes: Option<u32>,
    cycles: Option<u32>,
}

/// The words of a `.TRAN` or `.POP` card without those of [`OFF`].
pub(in crate::elab) fn simplis_words(toks: &mut Vec<String>) {
    toks.retain(|t| !OFF.contains(&&*t.to_ascii_lowercase()));
}

impl Elab<'_> {
    /// `.POP TRIG_GATE=X1.!D1 TRIG_COND=0_TO_1 MAX_PERIOD=10u [CONVERGENCE=] [TD_RUN_AFTER_POP_FAILS=]`.
    /// The trigger is still the name of the part here ([`Self::simplis_pop_fixup`]).
    pub(in crate::elab) fn simplis_pop(
        &mut self,
        c: &mut Circuit,
        mut toks: Vec<String>,
        loc: SrcLoc,
    ) -> Result<(), LErr> {
        simplis_words(&mut toks);
        let mut k = Keys::new(".POP".into(), "pop", 0, &toks)?;
        if c.pop.is_some() {
            return Err(k.bad("there is more than one"));
        }
        let gate = k.take("trig_gate").ok_or_else(|| k.missing("trig_gate"))?;
        let rise = k.word("trig_cond", "0_TO_1", "1_TO_0")?;
        let rise = rise.ok_or_else(|| k.missing("trig_cond"))?;
        let maxperiod = self.simplis_num(&mut k, "max_period")?;
        let mut given = |e: &mut Self, key: &str, or: f64| match k.has(key) {
            true => e.simplis_num(&mut k, key),
            false => Ok(or),
        };
        let tol = given(self, "convergence", 1e-9)?;
        let onfail = given(self, "td_run_after_pop_fails", 0.0)?;
        if !(maxperiod > 0.0 && tol > 0.0 && (onfail >= 0.0 || onfail == -1.0)) {
            return Err(k.bad(
                "MAX_PERIOD and CONVERGENCE > 0 and TD_RUN_AFTER_POP_FAILS >= 0 or -1 are needed",
            ));
        }
        if k.take("cycles_before_launch").is_some() {
            let msg = ".POP CYCLES_BEFORE_LAUNCH not used: it says where the search starts";
            (self.diags).push(Severity::Notice, "sx:pop:not-used", Some(loc), msg);
        }
        k.done()?;
        self.diags.feature("sx:dot:pop");
        c.pop = Some(fs_ir::Pop {
            node: gate.replace('!', "").to_lowercase(),
            level: f64::NAN,
            rise,
            maxperiod,
            tol,
            passes: 20,
            cycles: 5,
            uic: false,
            onfail,
        });
        Ok(())
    }

    /// The options of a SIMPLIS file; the others are given back.
    pub(in crate::elab) fn simplis_options(
        &mut self,
        toks: Vec<String>,
        loc: SrcLoc,
    ) -> Result<Vec<String>, LErr> {
        let (mut rest, mut unused) = (Vec::new(), Vec::new());
        for t in toks {
            let (key, v) = kv(&t).unwrap_or((&t, ""));
            match &*key.to_ascii_lowercase() {
                "pop_convergence" => self.sx_pop.tol = Some(self.eval_num(v, 0)?),
                k @ ("pop_itrmax" | "pop_output_cycles") => {
                    let x = self.eval_num(v, 0)?;
                    if !(x.fract() == 0.0 && (1.0..=1e6).contains(&x)) {
                        return Err(err(
                            format!("sx:option:{k}"),
                            format!("{t}: a count is needed"),
                        ));
                    }
                    match k {
                        "pop_itrmax" => self.sx_pop.passes = Some(x as u32),
                        _ => self.sx_pop.cycles = Some(x as u32),
                    }
                }
                "freq_domain" if v.eq_ignore_ascii_case("s") => {}
                k @ "freq_domain" => {
                    let msg = format!(".OPTIONS {t} is not supported: only S");
                    return Err(decline(format!("sx:option:{k}"), msg));
                }
                k if UNUSED.contains(&k) => unused.push(k.to_uppercase()),
                _ => rest.push(t),
            }
        }
        if !unused.is_empty() {
            let msg = format!(
                ".OPTIONS {} not used: what is printed or kept or when a run is given up, not how the \
                 circuit is solved",
                unused.join(", ")
            );
            (self.diags).push(Severity::Notice, "sx:not-used", Some(loc), msg);
        }
        Ok(rest)
    }

    /// The trigger of a `.POP`: the output of the part passes the middle of its two levels. With
    /// `LOGIC=NEG` it falls when the part goes from 0 to 1.
    pub(in crate::elab) fn simplis_pop_fixup(&mut self, c: &mut Circuit) -> Result<(), LErr> {
        let Some(p) = c.pop.as_mut().filter(|p| p.level.is_nan()) else {
            return Ok(());
        };
        let no = |msg: &str| {
            decline(
                "sx:prim:pop:trig_gate",
                format!(".POP: TRIG_GATE={}: {msg}", p.node),
            )
        };
        let part = (self.inst_ix.get(&*p.node)).map(|&i| &self.insts[i as usize]);
        let part = part.filter(|i| i.kind == InstKind::SxLogic);
        let part = part.ok_or_else(|| no("no logic part !D of this name"))?;
        let get = |key: &str| {
            let is = |q: &&Param| &*q.key == key;
            match part.params.iter().find(is).map(|q| &q.value) {
                Some(Value::Num(x)) => *x,
                _ => 0.0,
            }
        };
        if part.terminals[get("outputs") as usize] != 0 {
            return Err(no("its reference is not ground, which is not supported"));
        }
        (p.level, p.rise) = (
            0.5 * (get("vol") + get("voh")),
            p.rise != (get("neg") == 1.0),
        );
        p.node = self.nodes[part.terminals[0] as usize].0.clone();
        let set = std::mem::take(&mut self.sx_pop);
        p.tol = set.tol.unwrap_or(p.tol);
        p.passes = set.passes.unwrap_or(p.passes);
        p.cycles = set.cycles.unwrap_or(p.cycles);
        Ok(())
    }
}
