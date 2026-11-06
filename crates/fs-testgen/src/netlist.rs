//! The generator's circuit model and its LTspice netlist spelling.

/// Element kinds of the M0 device set. `Bv`/`Bi` are B sources with `V=`/`I=`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    R,
    C,
    L,
    K,
    V,
    I,
    E,
    F,
    G,
    H,
    Bv,
    Bi,
    D,
    S,
    /// MOSFET level 1 (stored d, s, g, b; spelled d g s b).
    M,
    /// BJT with explicit substrate (stored c, e, b, s; spelled c b e s).
    Q,
}

impl Kind {
    pub fn letter(self) -> char {
        match self {
            Kind::R => 'R',
            Kind::C => 'C',
            Kind::L => 'L',
            Kind::K => 'K',
            Kind::V => 'V',
            Kind::I => 'I',
            Kind::E => 'E',
            Kind::F => 'F',
            Kind::G => 'G',
            Kind::H => 'H',
            Kind::Bv | Kind::Bi => 'B',
            Kind::D => 'D',
            Kind::S => 'S',
            Kind::M => 'M',
            Kind::Q => 'Q',
        }
    }

    /// The output port conducts at DC (part of a DC path to ground).
    pub fn conductive(self) -> bool {
        matches!(
            self,
            Kind::R | Kind::L | Kind::V | Kind::E | Kind::H | Kind::Bv | Kind::D | Kind::S
        )
    }

    /// The output port imposes a voltage (V/L loop rule; L is a short at DC).
    pub fn voltage_defined(self) -> bool {
        matches!(self, Kind::V | Kind::L | Kind::E | Kind::H | Kind::Bv)
    }

    /// The output port imposes a current or is open at DC (I/C cutset rule).
    pub fn current_like(self) -> bool {
        matches!(
            self,
            Kind::C | Kind::I | Kind::G | Kind::F | Kind::Bi | Kind::M | Kind::Q
        )
    }

    /// Number of node terminals (output port first, then control nodes).
    pub fn terminals(self) -> usize {
        match self {
            Kind::K => 0,
            Kind::E | Kind::G | Kind::S | Kind::M | Kind::Q => 4,
            _ => 2,
        }
    }

    /// Has a branch current unknown in MNA.
    pub fn has_branch(self) -> bool {
        self.voltage_defined()
    }
}

pub type Node = usize;

#[derive(Clone, Debug, PartialEq)]
pub struct Elem {
    /// Full instance name (`R12`, `Bout`).
    pub name: String,
    pub kind: Kind,
    /// Output port (p, n), then control nodes (E, G, S).
    pub nodes: Vec<Node>,
    /// F/H: controlling V source; K: coupled inductors.
    pub refs: Vec<String>,
    /// The rest of the card: value, waveform, model name, `V=...`.
    pub spec: String,
    /// Primary value for the DC check: R ohms, L/C value, V/I DC value, E/F/G/H gain, K
    /// coupling, D/S small-signal conductance at the initial point, B 0.
    pub val: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Netlist {
    pub title: String,
    /// Header comment lines (without `*`).
    pub header: Vec<String>,
    /// Node names; index 0 is ground `0`.
    pub nodes: Vec<String>,
    pub elems: Vec<Elem>,
    pub params: Vec<String>,
    pub models: Vec<String>,
    /// `.ic` entries as (node, value text).
    pub ics: Vec<(Node, String)>,
    pub options: Vec<String>,
    /// `.save` vectors (bench circuits keep LTspice raw files small); none by default.
    pub saves: Vec<String>,
    pub tran: String,
    pub meas: Vec<String>,
}

impl Netlist {
    pub fn new(title: &str) -> Netlist {
        Netlist {
            title: title.into(),
            nodes: vec!["0".into()],
            ..Default::default()
        }
    }

    pub fn node(&mut self, name: &str) -> Node {
        if let Some(i) = self.nodes.iter().position(|n| n.eq_ignore_ascii_case(name)) {
            return i;
        }
        self.nodes.push(name.into());
        self.nodes.len() - 1
    }

    /// A fresh node `n<k>` (or with a prefix).
    pub fn fresh(&mut self, prefix: &str) -> Node {
        let mut k = self.nodes.len();
        loop {
            let name = format!("{prefix}{k}");
            if !self.nodes.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                self.nodes.push(name);
                return self.nodes.len() - 1;
            }
            k += 1;
        }
    }

    /// A fresh instance name for a kind (`R1`, `R2`, ... per letter).
    pub fn fresh_name(&self, kind: Kind) -> String {
        let l = kind.letter();
        let mut k = 1 + self.elems.iter().filter(|e| e.kind.letter() == l).count();
        loop {
            let name = format!("{l}{k}");
            if !self
                .elems
                .iter()
                .any(|e| e.name.eq_ignore_ascii_case(&name))
            {
                return name;
            }
            k += 1;
        }
    }

    pub fn add(
        &mut self,
        kind: Kind,
        nodes: &[Node],
        refs: &[&str],
        spec: String,
        val: f64,
    ) -> String {
        let name = self.fresh_name(kind);
        self.elems.push(Elem {
            name: name.clone(),
            kind,
            nodes: nodes.to_vec(),
            refs: refs.iter().map(|s| s.to_string()).collect(),
            spec,
            val,
        });
        name
    }

    pub fn find(&self, name: &str) -> Option<&Elem> {
        self.elems
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(name))
    }

    pub fn count(&self, kind: Kind) -> usize {
        self.elems.iter().filter(|e| e.kind == kind).count()
    }

    /// LTspice netlist text.
    pub fn text(&self) -> String {
        let mut s = String::new();
        s.push_str("* ");
        s.push_str(&self.title);
        s.push('\n');
        for h in &self.header {
            s.push_str("* ");
            s.push_str(h);
            s.push('\n');
        }
        for p in &self.params {
            s.push_str(p);
            s.push('\n');
        }
        for e in &self.elems {
            s.push_str(&e.name);
            // M/Q are stored (d|c, s|e, g|b, bulk) and spelled (d|c, g|b, s|e, bulk)
            let spelled: Vec<Node> = match e.kind {
                Kind::M | Kind::Q => vec![e.nodes[0], e.nodes[2], e.nodes[1], e.nodes[3]],
                _ => e.nodes.clone(),
            };
            for &n in &spelled {
                s.push(' ');
                s.push_str(&self.nodes[n]);
            }
            for r in &e.refs {
                s.push(' ');
                s.push_str(r);
            }
            if !e.spec.is_empty() {
                s.push(' ');
                s.push_str(&e.spec);
            }
            s.push('\n');
        }
        for m in &self.models {
            s.push_str(m);
            s.push('\n');
        }
        if !self.ics.is_empty() {
            s.push_str(".ic");
            for (n, v) in &self.ics {
                s.push_str(&format!(" V({})={}", self.nodes[*n], v));
            }
            s.push('\n');
        }
        for o in &self.options {
            s.push_str(o);
            s.push('\n');
        }
        if !self.saves.is_empty() {
            s.push_str(&format!(".save {}\n", self.saves.join(" ")));
        }
        s.push_str(&self.tran);
        s.push('\n');
        for m in &self.meas {
            s.push_str(m);
            s.push('\n');
        }
        s.push_str(".end\n");
        s
    }
}
