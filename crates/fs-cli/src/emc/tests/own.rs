//! `type = "own"`: a disturbance the user draws, for what no other kind covers.

use super::{Ctx, Group, Info, Reader, Refuse, Setup, TestType, Verdict};
use crate::emc::plan::texts;
use crate::study_file::{Data, Problems, number};

pub struct Own;

static INFO: Info = Info {
    name: "own",
    group: Group::Immunity,
    verdict: Verdict::Coupling,
    unit: "",
    standard: "",
    summary: "your own cards: they use {emc_level}, {emc_sign} and {emc_t0}; 'length' is the \
              duration of the disturbance",
    keys: &["cards", "length", "split"],
};

impl TestType for Own {
    fn info(&self) -> &'static Info {
        &INFO
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let get = |k: &str| c.test.keys.0.iter().find(|e| e.key == k);
        let wrong = |m: &str| Refuse::Plan(m.to_string());
        let mut p = Problems::new("");
        let cards = get("cards").map(|e| texts(e, "cards", &mut p));
        p.check().map_err(|p| Refuse::Plan(p.to_string()))?;
        let cards = (cards.filter(|c| !c.is_empty())).ok_or(wrong(
            "cards = [\"...\"] is missing: the parts of the disturbance",
        ))?;
        let length = (get("length")
            .and_then(|e| number(&e.value))
            .filter(|v| *v > 0.0))
        .ok_or(wrong(
            "length = \"10u\" is missing: how long the disturbance lasts",
        ))?;
        if !cards.iter().any(|c| c.to_lowercase().contains("emc_level")) {
            return Err(wrong(
                "no card uses {emc_level}, so every level would be the same circuit",
            ));
        }
        let uses = |w: &str| cards.iter().any(|c| c.to_lowercase().contains(w));
        let split = match get("split").map(|e| &e.value.data) {
            None => false,
            Some(Data::Bool(b)) => *b,
            Some(_) => return Err(wrong("split: need true or false")),
        };
        Ok(vec![Setup {
            name: String::new(),
            plane: uses("emc_ref"),
            signs: if uses("emc_sign") {
                vec![1.0, -1.0]
            } else {
                Vec::new()
            },
            split,
            split_return: false,
            cards,
            length,
            phases: Vec::new(),
            turns: Vec::new(),
            clocked: false,
            freqs: Vec::new(),
            added: Vec::new(),
            into: Vec::new(),
            lasts: false,
            max_step: None,
            fine_step: None,
            reader: Reader::Pass,
            series: Vec::new(),
            notes: vec!["the disturbance is the user's own circuit".into()],
            arrives: None,
        }])
    }
}
