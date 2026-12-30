//! Electrostatic discharge: into the pins or the shell of a port (contact, air), and into a
//! coupling plane next to the board. The generator is a circuit that reacts to the load
//! ([`crate::emcnet`] `gen_esd_*`); its return strap ends at the ground plane.

use fs_emi::standards::iec61000_4_2 as std2;

use super::keys::{Keys, check_node, first_port, on_plane, once, same};
use super::{Ctx, Group, Info, Refuse, Setup, TestType, Verdict, place, steps};
use crate::emc::deck::{REF, outer};
use crate::emc::plan::Port;
use crate::emcnet;
use crate::study_file::{Data, number};

pub struct Esd;
pub struct EsdAir;
pub struct EsdPlane;

const KEYS: &[&str] = &["at", "cable_L"];

static ESD: Info = Info {
    name: "esd",
    group: Group::Immunity,
    verdict: Verdict::Circuit,
    unit: "V",
    standard: std2::STANDARD,
    summary: "contact discharge into every wire of a port, or into the nodes 'at' (shell: the \
              return)",
    keys: KEYS,
};

static AIR: Info = Info {
    name: "esd-air",
    group: Group::Immunity,
    verdict: Verdict::Estimate,
    unit: "V",
    standard: std2::STANDARD,
    summary: "air discharge, as 'esd': an estimate, the standard describes no current for it",
    keys: KEYS,
};

static PLANE: Info = Info {
    name: "esd-plane",
    group: Group::Immunity,
    verdict: Verdict::Coupling,
    unit: "V",
    standard: std2::STANDARD,
    summary: "contact discharge into a coupling plane: 'board_C' and 'nodes' to the board, \
              'plane_C' to the ground plane",
    keys: &["board_C", "plane_C", "nodes"],
};

const DRIVE: &str = "level={emc_level*emc_sign} t0={emc_t0}";

impl TestType for Esd {
    fn info(&self) -> &'static Info {
        &ESD
    }
    fn levels(&self, _: &Port) -> &'static [(u64, f64)] {
        std2::CONTACT_LEVELS
    }
    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        discharges(c, false)
    }
}

impl TestType for EsdAir {
    fn info(&self) -> &'static Info {
        &AIR
    }
    fn levels(&self, _: &Port) -> &'static [(u64, f64)] {
        std2::AIR_LEVELS
    }
    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        discharges(c, true)
    }
}

fn discharges(c: &Ctx<'_>, air: bool) -> Result<Vec<Setup>, Refuse> {
    let keys = Keys(c.test);
    let at = keys.texts("at")?.unwrap_or(c.port.wires.clone());
    let source = emcnet::find(if air {
        "gen_esd_air"
    } else {
        "gen_esd_contact"
    });
    let source = source.expect("in the catalogue");
    let (mut base, mut common) = (Vec::new(), Vec::new());
    common.push("one discharge per run: charge left from earlier ones is not simulated".into());
    if air {
        common.push(
            "air discharge: the circuit of the contact discharge with a spark that closes in 1 ns, \
             our own assumption; real sparks vary from one to the next"
                .into(),
        );
    }
    if !at.iter().any(|n| same(n, &c.port.ret)) && !on_plane(c, &c.port.ret) {
        common.push(format!(
            "no discharge into the return {0} (shell); at = [\"{0}\"] does that",
            c.port.ret
        ));
    }
    let wired = at.iter().any(|n| c.port.wires.iter().any(|w| same(w, n)));
    let split = wired && cable(c, &keys, &mut base, &mut common)?;
    let mut out = Vec::new();
    for node in &at {
        check_node(c, "at", node)?;
        if on_plane(c, node) {
            return Err(Refuse::Plan(format!(
                "at: node {node} is the ground plane itself, a discharge into it does \
                 nothing"
            )));
        }
        let (mut cards, mut notes) = (base.clone(), common.clone());
        let nodes = [node.clone(), REF.into()];
        place(source, "gen", &nodes, DRIVE, &mut cards, &mut notes);
        steps(source, &mut cards);
        out.push(Setup {
            name: format!("into {node}"),
            into: vec![node.clone()],
            cards,
            split,
            plane: true,
            length: source.duration(),
            fine_step: source.fine_step(),
            signs: vec![1.0, -1.0],
            notes,
            ..Setup::default()
        });
    }
    Ok(out)
}

/// The cable between the board and the outside parts: without one an ideal source at the port
/// takes the whole discharge. `true`: the outside parts stand behind it.
fn cable(
    c: &Ctx<'_>,
    keys: &Keys<'_>,
    cards: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Result<bool, Refuse> {
    if c.port.outside.as_ref().is_some_and(|o| o.is_empty()) {
        return Ok(false);
    }
    let l = keys.num("cable_L", |v| v >= 0.0, "an inductance from 0 on")?;
    let l = l.ok_or(Refuse::Plan(
        "cable_L = \"1u\" is missing: the inductance of each wire between the board and the outside \
         parts (about 1 uH per metre). An ideal source right at the port would take the whole \
         discharge. 0: they stand at the port"
            .into(),
    ))?;
    if l == 0.0 {
        notes.push(
            "cable_L = 0: the outside parts stand right at the port and take a part of the \
             discharge"
                .into(),
        );
        return Ok(false);
    }
    for (i, w) in c.port.wires.iter().enumerate() {
        cards.push(format!("Lemc_cable{} {} {w} {l:e}", i + 1, outer(w)));
    }
    Ok(true)
}

impl TestType for EsdPlane {
    fn info(&self) -> &'static Info {
        &PLANE
    }
    fn levels(&self, _: &Port) -> &'static [(u64, f64)] {
        std2::CONTACT_LEVELS
    }
    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        if !first_port(c) {
            return Ok(Vec::new());
        }
        let keys = Keys(c.test);
        let need = |k: &str, what: &str| {
            let v = keys.num(k, |v| v > 0.0, "a capacitance above 0")?;
            v.ok_or(Refuse::Plan(format!("{k} = \"50p\" is missing: {what}")))
        };
        let board = need(
            "board_C",
            "the capacitance between the coupling plane and the ground of the board",
        )?;
        let ground = need(
            "plane_C",
            "the capacitance between the coupling plane and the ground plane",
        )?;
        let source = emcnet::find("gen_esd_contact").expect("in the catalogue");
        let hot = "emc_plate";
        let mut cards = vec![
            format!("Cemc_plate {hot} {REF} {ground:e}"),
            format!("Remc_plate {hot} {REF} {:e}", std2::PLANE_BLEED),
            format!("Cemc_body {hot} {} {board:e}", c.plan.ground),
        ];
        let mut notes = once(c, "the discharge acts on the whole board");
        let wrong = || Refuse::Plan("nodes: need { nrst = \"0.5p\" }, capacitances above 0".into());
        match keys.get("nodes").map(|e| &e.value.data) {
            None => notes.push(
                "the coupling plane couples to the ground of the board only; nodes = { nrst = \
                 \"0.5p\" } adds single nodes"
                    .into(),
            ),
            Some(Data::Table(t)) => {
                for (i, e) in t.0.iter().enumerate() {
                    let v = number(&e.value).filter(|v| *v > 0.0).ok_or(wrong())?;
                    check_node(c, "nodes", e.key.trim())?;
                    cards.push(format!("Cemc_node{} {hot} {} {v:e}", i + 1, e.key.trim()));
                }
            }
            Some(_) => return Err(wrong()),
        }
        notes.push(
            "the plane is one capacitor: its size, the distance and the current in it are not \
             modelled"
                .into(),
        );
        let nodes = [hot.to_string(), REF.into()];
        place(source, "gen", &nodes, DRIVE, &mut cards, &mut notes);
        steps(source, &mut cards);
        Ok(vec![Setup {
            cards,
            plane: true,
            length: source.duration(),
            fine_step: source.fine_step(),
            signs: vec![1.0, -1.0],
            notes,
            ..Setup::default()
        }])
    }
}
