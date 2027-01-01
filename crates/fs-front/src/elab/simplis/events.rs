//! Digital parts of SIMetrix files with plain cards, `A1 [a b] y model`.
//! They run in the engine of the parts with numbered pins. When the whole circuit is
//! known, every net that has analog parts as well gets its bridges, and each output the delay of
//! its load ([`Elab::digital_nets`]).

use std::collections::{BTreeMap, HashMap, HashSet};

use fs_ir::{ExprNode, InstId, InstKind, Leaf, Param, SrcLoc, Value};

use super::Keys;
use crate::elab::{Elab, LErr, decline};

/// One part: its terminals are a first analog one (ground for a part that is no bridge), the
/// outputs, the inputs.
pub struct EventPart {
    inst: InstId,
    env: usize,
    loc: SrcLoc,
    ty: String,
    outs: usize,
    /// Logic family of the inputs and of the outputs.
    family: [String; 2],
    /// Per input: capacitance, current that it takes at 0 and at 1.
    load: Vec<[f64; 3]>,
    /// Per direction of the outputs: delay, seconds per farad of load; the largest load at 0 and
    /// at 1.
    edge: [f64; 2],
    res: [f64; 2],
    most: [f64; 2],
}

impl EventPart {
    /// How many of its terminals are the first one and the digital ones.
    fn pins(&self) -> usize {
        1 + self.outs + self.load.len()
    }
}

/// Pins of a net: number of the part and of its terminal.
type Pins = Vec<(usize, usize)>;

/// Fewest and most inputs, outputs, and what the engine makes of a type: a type of its own and
/// whether the output is inverted.
fn shape(ty: &str) -> Option<([usize; 3], &str, bool)> {
    Some(match ty {
        "d_and" | "d_or" | "d_xor" => ([1, 32, 1], ty, false),
        "d_nand" => ([1, 32, 1], "d_and", true),
        "d_nor" => ([1, 32, 1], "d_or", true),
        "d_xnor" => ([1, 32, 1], "d_xor", true),
        "d_inverter" => ([1, 1, 1], "d_buffer", true),
        "d_buffer" | "adc_bridge" | "adc_schmitt" => ([1, 1, 1], "d_buffer", false),
        "d_dff" | "d_tff" => ([4, 4, 2], ty, false),
        "d_pullup" | "d_pulldown" => ([0, 0, 1], "d_constant", false),
        "dac_bridge" => ([1, 1, 1], ty, false),
        // (outputs: all that are not in the first list)
        "d_logic_block" => ([0, usize::MAX, 0], ty, false),
        _ => return None,
    })
}

impl Elab<'_> {
    /// Reads the card when its last word is the model of such a part.
    pub(super) fn simplis_events(&mut self, p: &super::Part) -> Result<bool, LErr> {
        let text = p.toks[1..].join(" ");
        let first = text.split(']').next().unwrap_or("").replace('[', " ");
        let first = first.split_whitespace().count();
        let text = text.replace(['[', ']'], " ");
        // (`null` or `#null` is an open pin: 0 as an input)
        let mut words: Vec<&str> = (text.split_whitespace())
            .map(|w| {
                if w.trim_start_matches('#').eq_ignore_ascii_case("null") {
                    "0"
                } else {
                    w
                }
            })
            .collect();
        let Some(model) = words.pop() else {
            return Ok(false);
        };
        // `%gd a b`: what it reads is the voltage between two nodes
        let pair = words.len() == 4 && words[0].trim_start_matches('%').eq_ignore_ascii_case("gd");
        let other = pair.then(|| {
            words.remove(0);
            self.node_name(p.env, words.remove(1))
        });
        let nodes: Vec<String> = words.iter().map(|w| self.node_name(p.env, w)).collect();
        if words.iter().any(|w| w.starts_with(['~', '%'])) {
            return Ok(false);
        }
        let ins = first.min(nodes.len());
        self.event_part(p.name.clone(), p.loc, p.env, model, &nodes, ins, other)
    }

    /// Adds one part with the nodes of its card (inputs, then outputs; so many in the first list), and
    /// the node that its input counts from. `false`: the model is of another type.
    #[allow(clippy::too_many_arguments)]
    fn event_part(
        &mut self,
        name: String,
        loc: SrcLoc,
        env: usize,
        model: &str,
        nodes: &[String],
        first: usize,
        other: Option<String>,
    ) -> Result<bool, LErr> {
        let model = self.simplis_model(env, model, &name, |t| shape(t).is_some())?;
        let Some((ty, mut m)) = model else {
            return Ok(false);
        };
        let ([lo, mut hi, mut outs], kind, neg) = shape(&ty).expect("filtered");
        let block = ty == "d_logic_block";
        if block {
            (hi, outs) = (first, nodes.len() - first);
        }
        let kind = Value::Str(kind.into());
        if !(lo + outs..=hi + outs).contains(&nodes.len()) {
            return Err(m.bad(&format!("{} nodes do not fit a {ty}", nodes.len())));
        }
        let (reads, drives) = (ty.starts_with("adc"), ty.starts_with("dac"));
        let pull = ty.starts_with("d_pull");
        if other.is_some() && !reads {
            return Err(m.bad(&format!("%gd is not for a {ty}")));
        }
        let family = m.take("family");
        let family = ["in_family", "out_family"].map(|k| {
            let f = m.take(k).or(family.clone()).unwrap_or("univ".into());
            f.trim_matches(['"', '\'']).to_lowercase()
        });
        let yes = |on: bool| f64::from(u8::from(on));
        let mut num = vec![("neg", yes(neg)), ("bridge", yes(reads || drives))];
        let mut part = EventPart {
            inst: self.insts.len() as InstId,
            env,
            loc,
            outs: if drives { 0 } else { outs },
            family,
            load: Vec::new(),
            edge: [0.0; 2],
            res: [0.0; 2],
            most: [f64::NEG_INFINITY, f64::INFINITY],
            ty,
        };
        if !(reads || pull) {
            let own = match part.ty.as_str() {
                "d_dff" => "data_load=1e-12 clk_load=1e-12 set_load=1e-12 reset_load=1e-12",
                "d_tff" => "t_load=1e-12 clk_load=1e-12 set_load=1e-12 reset_load=1e-12",
                _ => "input_load=1e-12",
            };
            let at = self.event_nums(&mut m, "sink_current=0 source_current=0")?;
            for (_, c) in self.event_nums(&mut m, own)? {
                part.load.push([c, at[0].1, at[1].1]);
            }
            part.load.resize(nodes.len() - outs, part.load[0]);
        }
        if !(drives || pull || block) {
            let v = self.event_nums(&mut m, "rise_delay=1e-9 fall_delay=1e-9")?;
            part.edge = [v[0].1, v[1].1];
        }
        if !(reads || drives || pull) {
            let v = self.event_nums(&mut m, "out_res=100 min_sink=-1e-3 max_source=1e-3")?;
            part.most = [v[1].1, v[2].1];
            for (r, key) in part.res.iter_mut().zip(["out_res_pos", "out_res_neg"]) {
                *r = self.event_num(&mut m, key, v[0].1)?;
            }
        }
        for key in ["open_c", "open_e"] {
            if self.event_yes(&mut m, key)? {
                return Err(m.no(key, "an output that is open at one level"));
            }
        }
        match part.ty.as_str() {
            "d_buffer" if self.event_num(&mut m, "stored_delay", 0.0)? != 0.0 => {
                return Err(m.no("stored_delay", "a STORED_DELAY"));
            }
            "d_dff" | "d_tff" => {
                let v = "clk_delay=1e-9 set_delay=1e-9 reset_delay=1e-9 ic=0";
                num.extend(self.event_nums(&mut m, v)?);
                if ![0.0, 1.0].contains(&num[num.len() - 1].1) {
                    return Err(m.bad("IC= other than 0 and 1 is not supported"));
                }
            }
            "d_logic_block" => {
                let v = "out_delay=1e-9 reg_delay=1e-9 setup_time=0 hold_time=0 min_clock=0";
                num.extend(self.event_nums(&mut m, v)?);
            }
            "d_pullup" | "d_pulldown" => {
                num.push(("ic", yes(part.ty == "d_pullup")));
                part.load
                    .push([self.event_num(&mut m, "load", 0.0)?, 0.0, 0.0]);
                if self.event_yes(&mut m, "strong")? {
                    part.ty = "strong".into();
                }
            }
            "adc_bridge" | "adc_schmitt" => {
                let v = "in_low=0.1 in_high=0.9 out_low=0 out_high=5 time_tol=1e-10 clamp_res=1 \
                         clamp_bias=0.8";
                let v = self.event_nums(&mut m, v)?;
                let [lo, hi] = [v[0].1, v[1].1];
                num.extend([("th", 0.5 * (lo + hi)), ("hystwd", hi - lo)]);
                for (key, k) in [("clamp_low", 2), ("clamp_high", 3)] {
                    num.push((key, self.event_num(&mut m, key, v[k].1)?));
                }
                num.extend(v);
                if part.ty == "adc_bridge" {
                    num.push(("band", 1.0));
                } else {
                    num.extend(self.event_nums(&mut m, "init_cond=0")?);
                }
            }
            "dac_bridge" => {
                // (g_hiz: of an output that is off, which none of these parts has)
                let v = "out_low=0 out_high=5 g_resistive=0.001 g_pullup=0.01 g_pulldown=0.01 \
                         t_rise=1e-9 t_fall=1e-9 knee_high=3 knee_low=2 v_smooth=0 g_hiz=1e-9";
                num.extend(self.event_nums(&mut m, v)?);
            }
            _ => {}
        }
        let text = block.then(|| self.block_text(&mut m)).transpose()?;
        m.done()?;
        if !reads {
            num.push(("th", 1.0)); // an input at ground reads 0
        }
        num.extend([("outs", part.outs as f64), ("ref", 1.0)]);
        let mut terms: Vec<u32> = nodes.iter().map(|n| self.node_id(n, false)).collect();
        terms.rotate_right(outs);
        for k in (0..part.outs)
            .filter(|&k| terms[k] == 0)
            .collect::<Vec<_>>()
        {
            terms[k] = self.internal(&format!("{name}#{k}"));
        }
        if reads {
            terms.reverse();
            terms.extend(other.map(|n| self.node_id(&n, false)));
        } else if !drives {
            terms.insert(0, 0);
        }
        self.diags.feature(format!("sx:xspice:{}", part.ty));
        let i = self.inst(name, InstKind::SxDigital, terms, loc);
        self.push(i)?;
        self.event_param(part.inst, "type", kind);
        if let Some(words) = text {
            self.event_param(part.inst, "text", Value::List(words));
        }
        for (key, v) in num {
            self.event_set(part.inst, key, v);
        }
        self.sx_parts.push(part);
        Ok(true)
    }

    fn event_set(&mut self, id: InstId, key: &str, v: f64) {
        self.event_param(id, key, Value::Num(v));
    }

    fn event_param(&mut self, id: InstId, key: &str, value: Value) {
        let key = key.into();
        (self.insts[id as usize].params).push(Param { key, value });
    }

    /// The parameters `key=default` of a list.
    fn event_nums<'a>(&mut self, m: &mut Keys, list: &'a str) -> Result<Vec<(&'a str, f64)>, LErr> {
        (list.split_whitespace().filter_map(|w| w.split_once('=')))
            .map(|(k, v)| Ok((k, self.event_num(m, k, v.parse().expect("a number"))?)))
            .collect()
    }

    pub(super) fn event_num(&mut self, m: &mut Keys, key: &str, other: f64) -> Result<f64, LErr> {
        if m.has(key) {
            self.simplis_num(m, key)
        } else {
            Ok(other)
        }
    }

    fn event_yes(&mut self, m: &mut Keys, key: &str) -> Result<bool, LErr> {
        match m.take(key).map(|v| v.to_lowercase()).as_deref() {
            None | Some("false" | "0") => Ok(false),
            Some("true" | "1") => Ok(true),
            Some(_) => Err(m.bad(&format!("{key}= is neither TRUE nor FALSE"))),
        }
    }

    /// The nets of these parts, when the circuit is complete.
    pub(in crate::elab) fn digital_nets(&mut self) {
        self.event_bridges();
        for (u, [outs, ins]) in self.event_nets() {
            let first = outs.first().or(ins.first()).expect("a pin").0;
            if let Err(e) = self.event_net(u, outs, &ins) {
                self.report(e, Some(self.sx_parts[first].loc));
            }
        }
    }

    /// Per net: the pins that drive it and those that read it, as part and number of the terminal.
    fn event_nets(&self) -> BTreeMap<u32, [Pins; 2]> {
        let mut nets = BTreeMap::<u32, [Pins; 2]>::new();
        for (k, p) in self.sx_parts.iter().enumerate() {
            let terms = &self.insts[p.inst as usize].terminals;
            let digital = terms.iter().enumerate().take(p.pins()).skip(1);
            for (t, &u) in digital.filter(|(_, u)| **u != 0) {
                nets.entry(u).or_default()[usize::from(t > p.outs)].push((k, t));
            }
        }
        nets
    }

    /// Splits every net that analog parts touch: its inputs behind one bridge, its output before
    /// another one.
    fn event_bridges(&mut self) {
        let own: HashMap<InstId, usize> =
            (self.sx_parts.iter().map(|p| (p.inst, p.pins()))).collect();
        let mut analog = HashSet::new();
        for (k, i) in self.insts.iter().enumerate() {
            let digital = own.get(&(k as InstId)).map_or(0..0, |&n| 1..n);
            let pins = i.terminals.iter().enumerate();
            analog.extend(pins.filter(|(t, _)| !digital.contains(t)).map(|(_, &u)| u));
        }
        for e in &self.pool.pool.nodes {
            if let ExprNode::Leaf(Leaf::V(u)) = e {
                analog.insert(*u);
            }
        }
        for (u, sides) in self.event_nets() {
            for (side, pins) in sides.into_iter().enumerate().rev() {
                let Some(&(first, _)) = pins.first().filter(|_| analog.contains(&u)) else {
                    continue;
                };
                let family = |k: usize| &self.sx_parts[k].family[1 - side];
                let model = format!("{}_{}", family(first), ["dac", "adc"][side]);
                let one = pins.iter().all(|p| family(p.0) == family(first));
                let (env, loc) = (self.sx_parts[first].env, self.sx_parts[first].loc);
                let net = self.nodes[u as usize].0.clone();
                let inner = format!("{net}#{side}");
                let new = self.internal(&inner);
                for (k, t) in pins {
                    self.insts[self.sx_parts[k].inst as usize].terminals[t] = new;
                }
                let mut nodes = [inner.clone(), net.clone()];
                nodes.rotate_right(side);
                let done = self.event_part(format!("{inner}b"), loc, env, &model, &nodes, 1, None);
                let msg = match done {
                    Ok(true) if one => continue,
                    Ok(true) => "parts of two logic families".into(),
                    Ok(false) => format!("no model {model} (include the library that has it)"),
                    Err(e) => e.msg,
                };
                let msg = format!("{net}: bridge between digital and analog parts: {msg}");
                self.report(decline("sx:xspice:bridge", msg), Some(loc));
            }
        }
    }

    /// One net: which output drives it, and the delay of its load.
    fn event_net(&mut self, u: u32, outs: Pins, ins: &Pins) -> Result<(), LErr> {
        let net = self.nodes[u as usize].0.clone();
        let bad = |what: &str| Err(decline("sx:xspice:net", format!("{net}: {what}")));
        let (pulls, mut outs): (Pins, Pins) =
            (outs.into_iter()).partition(|o| self.sx_parts[o.0].ty.starts_with("d_pull"));
        let mut load = [0.0; 3];
        for &(k, t) in pulls.iter().chain(ins) {
            let p = &self.sx_parts[k];
            let own = p.load[(t - 1).saturating_sub(p.outs)];
            load = [0, 1, 2].map(|n| load[n] + own[n]);
        }
        let weak = outs.is_empty();
        if weak {
            outs = pulls;
        } else {
            // a pull resistor has no say beside an output
            for (k, t) in pulls {
                let open = self.internal(&format!("{net}#p{k}"));
                self.insts[self.sx_parts[k].inst as usize].terminals[t] = open;
            }
        }
        let (k, t) = match outs[..] {
            [o] => o,
            // (or a part that would drive it is refused itself)
            [] if !self.failed_elems.is_empty() => return Ok(()),
            [] => return bad("no output drives this digital net"),
            _ => return bad("a second digital output on the net"),
        };
        let p = &self.sx_parts[k];
        if load[1] < p.most[0] || load[2] > p.most[1] {
            return bad("the inputs take more current than MIN_SINK or MAX_SOURCE");
        }
        let (id, loc) = (p.inst, p.loc);
        // (the delays of a logic block itself stand in its text)
        let least = if p.ty == "d_logic_block" { 0.0 } else { 1e-12 };
        let delay = [0, 1].map(|n| fs_spec::fmax(p.edge[n] + p.res[n] * load[0], least));
        if p.ty.starts_with("adc") {
            self.event_set(id, "sink", load[1]);
            self.event_set(id, "source", load[2]);
            if load[0] > 0.0 {
                let pins = &self.insts[id as usize].terminals;
                let (node, other) = (pins[0], pins.get(2).copied().unwrap_or(0));
                let c = Value::Num(load[0]);
                self.synth(&net, "load", InstKind::Capacitor, node, other, c, loc)?;
            }
        }
        let pin = ["", "_n"]
            .get(t - 1)
            .map_or(t.to_string(), |s| s.to_string());
        self.event_set(id, &format!("rise{pin}"), delay[0]);
        self.event_set(id, &format!("fall{pin}"), delay[1]);
        for &(k, _) in ins.iter().filter(|_| weak) {
            self.event_set(self.sx_parts[k].inst, "weak", 1.0);
        }
        Ok(())
    }
}
