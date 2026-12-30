//! From a pin to its model and package values. Nothing is chosen silently: a selector with several
//! models, a package that would have to be left out, a pin without a buffer are errors.

use crate::Level;
use crate::index::{Kind, similar};
use crate::{Component, Corner, Error, Ibis, Model, PinKind, PinMap};

/// Where the package values come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PackageFrom {
    /// The order of the format: `[Package Model]`, then `[Pin]`, then `[Package]`.
    #[default]
    File,
    /// `[Package Model]` only.
    Model,
    /// `[Pin]`, then `[Package]`.
    Pin,
    None,
}

/// What the user asks for.
#[derive(Clone, Debug, Default)]
pub struct Request {
    /// Needed when the file has several components.
    pub component: Option<String>,
    /// Either a pin or a model.
    pub pin: Option<String>,
    pub model: Option<String>,
    /// The model of a `[Model Selector]`.
    pub select: Option<String>,
    pub package: PackageFrom,
}

/// Lumped package of one pin: `R` and `L` in series from the die to the pin, `C` at the pin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Package {
    pub r: f64,
    pub l: f64,
    pub c: f64,
    /// Where the values stand in the file.
    pub origin: String,
    /// The pin couples to others: `r`, `l`, `c` are its own values, the circuit is made for all
    /// pins of the component together ([`crate::package`]).
    pub coupled: Option<Coupled>,
}

/// A place in a package model.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Coupled {
    /// Name of the package model.
    pub name: String,
    /// The file it stands in: 0 = this one, else the number in the list given to
    /// [`Ibis::choose`], counted from 1.
    pub file: usize,
    /// Place in [`crate::PackageModel::pins`].
    pub pin: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chosen {
    /// The component of the pin; `None` for a model by name.
    pub component: Option<String>,
    pub model: String,
    pub package: Package,
    /// Facts about the pin that the netlist has to take care of.
    pub notes: Vec<String>,
}

/// `name` with the nearest names of the file.
fn unknown<'a>(what: &str, name: &str, all: impl Iterator<Item = &'a str>) -> Error {
    let near = similar(name, all);
    let hint = if near.is_empty() {
        String::new()
    } else {
        format!(" (similar: {})", near.join(", "))
    };
    Error::new(format!("no {what} {name}{hint}"))
}

impl Ibis {
    /// The model and the package values for `q` in `corner`. `pkg`: the `.pkg` files next to this
    /// one, for a `[Package Model]` that this file does not define.
    pub fn choose(&self, q: &Request, corner: Corner, pkg: &[&Ibis]) -> Result<Chosen, Error> {
        let mut map = None;
        let mut component = None;
        let mut notes = vec![];
        let (name, line, package) = match (&q.pin, &q.model) {
            (Some(_), Some(_)) => return Err(Error::new("give a pin or a model, not both")),
            (None, None) => return Err(Error::new("neither a pin nor a model is given")),
            (None, Some(m)) => {
                if matches!(q.package, PackageFrom::Pin | PackageFrom::Model) {
                    return Err(Error::new("a model without a pin has no package"));
                }
                let origin = "none (a model without a pin)".into();
                let p = Package {
                    origin,
                    ..Package::default()
                };
                (m.clone(), 0, p)
            }
            (Some(pin), None) => {
                let c = self.one_component(q.component.as_deref())?;
                component = Some(c.name.clone());
                let p = c
                    .pin(pin)
                    .ok_or_else(|| unknown("pin", pin, c.pins.iter().map(|p| p.name.as_str())))?;
                match p.kind {
                    PinKind::Signal => {}
                    k => {
                        let msg = format!("pin {pin} ({}) is {k:?}: no buffer", p.signal);
                        return Err(Error::at(p.line, msg));
                    }
                }
                if let Some(s) = c.series.iter().find(|s| s.pin == *pin || s.pin2 == *pin) {
                    let msg = format!(
                        "pin {pin}: the element of [Series Pin Mapping] to pin {} is not supported",
                        if s.pin == *pin { &s.pin2 } else { &s.pin }
                    );
                    return Err(Error::at(s.line, msg));
                }
                self.pin_notes(&c, pin, &mut notes);
                map = c.mapping.iter().find(|m| m.pin == *pin).cloned();
                (
                    p.model.clone(),
                    p.line,
                    self.package_of(&c, pin, q.package, corner, pkg)?,
                )
            }
        };
        let model = self.one_model(&name, line, q.select.as_deref())?;
        if let Some(m) = &map {
            notes.extend(rails(m, &self.model(&model)?));
        }
        Ok(Chosen {
            component,
            model,
            package,
            notes,
        })
    }

    fn one_component(&self, name: Option<&str>) -> Result<Component, Error> {
        let all = || self.components.iter().map(|c| c.name.as_str());
        match (name, &self.components[..]) {
            (Some(n), _) if self.has(Kind::Component, n) => self.component(n),
            (Some(n), _) => Err(unknown("component", n, all())),
            (None, [c]) => self.component(&c.name),
            (None, []) => Err(Error::new("the file has no component")),
            (None, _) => {
                let list: Vec<&str> = all().take(20).collect();
                let msg = format!("several components, choose one: {}", list.join(", "));
                Err(Error::new(msg))
            }
        }
    }

    /// `name` is a model or a selector.
    fn one_model(&self, name: &str, line: usize, select: Option<&str>) -> Result<String, Error> {
        if !self.has(Kind::Selector, name) {
            if !self.has(Kind::Model, name) {
                let all = self.models.iter().chain(&self.selectors);
                let e = unknown("model", name, all.map(|n| n.name.as_str()));
                return Err(Error::at(line, e.msg));
            }
            return match select {
                Some(s) if s != name => {
                    let msg = format!("{name} is a single model, there is no {s} to select");
                    Err(Error::at(line, msg))
                }
                _ => Ok(name.into()),
            };
        }
        let s = self.selector(name)?;
        let names = || s.choices.iter().map(|c| c.model.as_str());
        let model = match (select, &s.choices[..]) {
            (Some(m), _) if names().any(|n| n == m) => m,
            (Some(m), _) => {
                let e = unknown(&format!("choice in selector {name}:"), m, names());
                return Err(Error::at(s.line, e.msg));
            }
            (None, [c]) => &c.model,
            (None, _) => {
                let list: Vec<&str> = names().take(40).collect();
                let more = s.choices.len().saturating_sub(40);
                let more = if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                };
                let msg = format!(
                    "selector {name} has several models, choose one: {}{more}",
                    list.join(", ")
                );
                return Err(Error::at(s.line, msg));
            }
        };
        if !self.has(Kind::Model, model) {
            let msg = format!("selector {name}: the file has no model {model}");
            return Err(Error::at(s.line, msg));
        }
        Ok(model.into())
    }

    fn pin_notes(&self, c: &Component, pin: &str, notes: &mut Vec<String>) {
        for d in c.diff.iter().filter(|d| d.pin == pin || d.inv_pin == pin) {
            let (role, other) = if d.pin == pin {
                ("the true", &d.inv_pin)
            } else {
                ("the inverting", &d.pin)
            };
            let delay = if d.tdelay[0] != 0.0 {
                format!("; its launch delay of {:e} s is not applied", d.tdelay[0])
            } else {
                String::new()
            };
            notes.push(format!(
                "pin {pin} is {role} half of a pair with pin {other} (line {}): each half is a part \
                 of its own, the inverting one needs the inverted input{delay}",
                d.line
            ));
        }
        if let Some(m) = c.mapping.iter().find(|m| m.pin == pin) {
            notes.push(buses(c, m));
        }
        for u in c.unsupported.iter().filter(|u| !is_package(&u.what)) {
            notes.push(format!("{} (line {}) is not used", u.what, u.line));
        }
    }

    fn package_of(
        &self,
        c: &Component,
        pin: &str,
        from: PackageFrom,
        corner: Corner,
        pkg: &[&Ibis],
    ) -> Result<Package, Error> {
        if from == PackageFrom::None {
            return Ok(Package {
                origin: "none".into(),
                ..Package::default()
            });
        }
        if from == PackageFrom::File
            && let Some(u) = c.unsupported.iter().find(|u| is_package(&u.what))
        {
            let msg = format!(
                "{} is not supported: pkg=pin uses the simple values, pkg=none leaves the package \
                 out",
                u.what
            );
            return Err(Error::at(u.line, msg));
        }
        if from != PackageFrom::Pin {
            match &c.package_model {
                Some((name, line)) => {
                    if let Some(p) = self.package_model_of(name, *line, pin, pkg)? {
                        return Ok(p);
                    }
                    if from == PackageFrom::Model {
                        let msg = format!("package model {name} has no pin {pin}");
                        return Err(Error::at(*line, msg));
                    }
                }
                None if from == PackageFrom::Model => {
                    let msg = format!("component {} has no [Package Model]", c.name);
                    return Err(Error::at(c.line, msg));
                }
                None => {}
            }
        }
        let p = c.pin(pin);
        let own = p.map_or([f64::NAN; 3], |p| [p.r, p.l, p.c]);
        let all: [f64; 3] = std::array::from_fn(|k| match (own[k].is_nan(), &c.package[k]) {
            (false, _) => own[k],
            (true, Some(t)) => corner.of(t),
            (true, None) => 0.0,
        });
        if all.iter().any(|v| !(*v >= 0.0 && v.is_finite())) {
            let msg = format!("pin {pin}: a package value is negative");
            return Err(Error::at(p.map_or(c.line, |p| p.line), msg));
        }
        let own = own.iter().filter(|v| !v.is_nan()).count();
        let origin = match own {
            0 => "[Package]",
            3 => "[Pin]",
            _ => "[Pin], what is missing there from [Package]",
        };
        Ok(Package {
            r: all[0],
            l: all[1],
            c: all[2],
            origin: origin.into(),
            coupled: None,
        })
    }

    /// The pin's own values in a package model, and its place there when it couples to others.
    fn package_model_of(
        &self,
        name: &str,
        line: usize,
        pin: &str,
        pkg: &[&Ibis],
    ) -> Result<Option<Package>, Error> {
        const HINT: &str = "pkg=pin uses the simple values, pkg=none leaves the package out";
        let at = |file: usize| if file == 0 { self } else { pkg[file - 1] };
        let mut found = (0..=pkg.len()).filter(|&k| at(k).has(Kind::Package, name));
        let Some(file) = found.next() else {
            let msg = format!(
                "package model {name} is neither in this file nor in a .pkg file next to it; {HINT}"
            );
            return Err(Error::at(line, msg));
        };
        // the file's own definition counts before those of other files
        if file > 0 && found.next().is_some() {
            let msg = format!("package model {name} is in several .pkg files; {HINT}");
            return Err(Error::at(line, msg));
        }
        let p = at(file).package_model(name)?;
        if let Some(n) = p.notes.iter().find(|n| n.level == Level::Error) {
            let msg = format!("package model {name}: {}; {HINT}", n.msg);
            return Err(Error::at(n.line, msg));
        }
        let merged = |(a, b): &(String, Vec<String>)| a == pin || b.iter().any(|q| q == pin);
        if let Some(u) = p.unsupported.first() {
            let msg = format!("package model {name}: {} is not supported; {HINT}", u.what);
            return Err(Error::at(u.line, msg));
        }
        if p.merged.iter().any(merged) {
            let msg = format!("package model {name}: pin {pin} is in [Merged Pins]; {HINT}");
            return Err(Error::at(p.line, msg));
        }
        let Some(k) = p.pins.iter().position(|q| q == pin) else {
            return Ok(None);
        };
        let mut v = [0.0; 3];
        for (o, m) in v.iter_mut().zip([&p.r, &p.l, &p.c]) {
            let Some(m) = m else { continue };
            *o = m.get(k, k);
        }
        Ok(Some(Package {
            r: v[0],
            l: v[1],
            c: v[2],
            origin: format!("[Define Package Model] {name}"),
            coupled: p.couples(k).then(|| Coupled {
                name: name.into(),
                file,
                pin: k,
            }),
        }))
    }
}

fn is_package(what: &str) -> bool {
    let w = what.to_ascii_lowercase();
    w.contains("interconnect") || w.contains("package")
}

/// The supply and ground bus of a pin and who shares them.
fn buses(c: &Component, m: &PinMap) -> String {
    let one = |what: &str, bus: &Option<String>, of: &dyn Fn(&PinMap) -> &Option<String>| {
        let Some(bus) = bus else {
            return format!("{what}: not connected");
        };
        let kind = |k: PinKind| {
            let on = c.mapping.iter().filter(|o| of(o).as_ref() == Some(bus));
            on.filter(|o| c.pin(&o.pin).is_some_and(|p| p.kind == k))
                .count()
        };
        format!(
            "{what} {bus} ({} supply pins, {} signal pins)",
            kind(PinKind::Power) + kind(PinKind::Gnd),
            kind(PinKind::Signal)
        )
    };
    format!(
        "[Pin Mapping] (line {}): {}, {}. The netlist connects the supplies: parts on one bus \
         belong to the same nodes",
        m.line,
        one("supply bus", &m.pullup, &|m| &m.pullup),
        one("ground bus", &m.pulldown, &|m| &m.pulldown)
    )
}

/// Where the buses of a pin do not fit the tables of its model. The part has one node for both
/// supplies of a side.
fn rails(map: &PinMap, m: &Model) -> Vec<String> {
    let mut v = vec![];
    let at = map.line;
    let range = m.voltage_range;
    let zero = Some([0.0; 3]);
    for (what, bus, clamp, table, clamp_table, volts) in [
        (
            ["pull-up", "power clamp", "supply"],
            &map.pullup,
            &map.power_clamp,
            &m.pullup,
            &m.power_clamp,
            [
                m.pullup_reference.or(range),
                m.power_clamp_reference.or(range),
            ],
        ),
        (
            ["pull-down", "ground clamp", "ground"],
            &map.pulldown,
            &map.gnd_clamp,
            &m.pulldown,
            &m.gnd_clamp,
            [
                m.pulldown_reference.or(zero),
                m.gnd_clamp_reference.or(zero),
            ],
        ),
    ] {
        for (bus, table, what) in [(bus, table, what[0]), (clamp, clamp_table, what[1])] {
            if bus.is_none() && table.is_some() {
                v.push(format!(
                    "[Pin Mapping] (line {at}): the {what} of this pin is not connected, but model \
                     {} has a table for it, which is used",
                    m.name
                ));
            }
        }
        if table.is_none() || clamp_table.is_none() {
            continue;
        }
        let (Some(a), Some(b)) = (bus, clamp) else {
            continue;
        };
        if a != b {
            v.push(format!(
                "[Pin Mapping] (line {at}): {} on bus {a}, {} on bus {b}. The part has one {} pin: \
                 both follow the voltage there",
                what[0], what[1], what[2]
            ));
        } else if let [Some(x), Some(y)] = volts
            && (x[0] - y[0]).abs() > 0.01 * crate::fmax(x[0].abs(), y[0].abs())
        {
            v.push(format!(
                "[Pin Mapping] (line {at}): {} and {} are both on bus {a}, but model {} has {} V \
                 and {} V for them",
                what[0], what[1], m.name, x[0], y[0]
            ));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selfmade::{Contents, Toy, component, header, model};

    fn file(extra: &str) -> Ibis {
        let (t, o) = (Toy::cmos(), Contents::default());
        let s = format!(
            "{}{}{extra}{}{}[Model Selector] sel\nA 40 ohm\nB 34 ohm\n[End]\n",
            header("s.ibs"),
            component("CHIP", &["A", "sel"]),
            model("A", &t, &o),
            model("B", &t, &o),
        );
        Ibis::read(s.into_bytes()).unwrap()
    }

    fn pin(p: &str) -> Request {
        Request {
            pin: Some(p.into()),
            ..Request::default()
        }
    }

    #[test]
    fn a_pin_gives_model_and_package() {
        let f = file("");
        let c = f.choose(&pin("1"), Corner::Max, &[]).unwrap();
        assert_eq!(c.model, "A");
        // R and L stand at the pin, C only in [Package]
        assert_eq!(
            (c.package.r, c.package.l, c.package.c),
            (0.15, 1.1e-9, 0.4e-12)
        );
        assert!(c.package.origin.contains("from [Package]"));
        let none = Request {
            package: PackageFrom::None,
            ..pin("1")
        };
        assert_eq!(f.choose(&none, Corner::Typ, &[]).unwrap().package.l, 0.0);
    }

    #[test]
    fn nothing_is_chosen_silently() {
        let f = file("");
        let e = |q: &Request| f.choose(q, Corner::Typ, &[]).unwrap_err().to_string();
        let sel = e(&pin("2"));
        assert!(sel.contains("choose one: A, B"), "{sel}");
        let with = |s: &str| Request {
            select: Some(s.into()),
            ..pin("2")
        };
        assert_eq!(f.choose(&with("B"), Corner::Typ, &[]).unwrap().model, "B");
        assert!(e(&with("b")).contains("similar: B"));
        assert!(e(&pin("V1")).contains("no buffer"));
        assert!(e(&pin("9")).contains("no pin 9"));
        assert!(e(&Request::default()).contains("neither"));
        let other = Request {
            component: Some("chip".into()),
            ..pin("1")
        };
        assert!(e(&other).contains("similar: CHIP"));
    }

    #[test]
    fn a_package_that_would_be_left_out_is_an_error() {
        let f = file("[Package Model] P\n");
        let e = f
            .choose(&pin("1"), Corner::Typ, &[])
            .unwrap_err()
            .to_string();
        assert!(e.contains("pkg=pin") && e.contains(".pkg"), "{e}");
        let q = Request {
            package: PackageFrom::Pin,
            ..pin("1")
        };
        assert_eq!(f.choose(&q, Corner::Typ, &[]).unwrap().package.r, 0.15);
    }

    const PACKAGE: &str = "[Define Package Model] P\n[Description] d\n[Number Of Pins] 3\n\
         [Pin Numbers]\n1\n2\nV1\n[Model Data]\n[Resistance Matrix] Banded_matrix\n[Bandwidth] 0\n\
         [Row] 1\n0.1\n[Row] 2\n0.2\n[Row] V1\n0.3\n[Inductance Matrix] Full_matrix\n\
         [Row] 1\n4n 1n 0\n[Row] 2\n4n 0\n[Row] V1\n5n\n[Capacitance Matrix] Sparse_matrix\n\
         [Row] 1\n1 2p\n[Row] 2\n2 2p\n[Row] V1\nV1 2p\n[End Model Data]\n[End Package Model]\n";

    #[test]
    fn package_model_here_or_next_to_the_file() {
        let f = file("[Package Model] P\n");
        let pkg = format!("{}{PACKAGE}[End]\n", header("p.pkg"));
        let p = Ibis::read(pkg.into_bytes()).unwrap();
        let get = |o: &[&Ibis]| f.choose(&pin("1"), Corner::Typ, o).map(|c| c.package);
        let c = get(&[&f, &p]).unwrap();
        assert_eq!((c.r, c.l, c.c), (0.1, 4e-9, 2e-12));
        let k = c.coupled.unwrap();
        assert_eq!((k.name.as_str(), k.file, k.pin), ("P", 2, 0));
        assert!(get(&[&p, &p]).unwrap_err().msg.contains("several .pkg"));
        // the own definition counts first
        let s = f.data.clone();
        let s = String::from_utf8(s).unwrap();
        let own = s.replace("[End]\n", &format!("{PACKAGE}[End]\n"));
        let own = Ibis::read(own.into_bytes()).unwrap();
        let c = own.choose(&pin("1"), Corner::Typ, &[&p]).unwrap();
        assert_eq!(c.package.coupled.unwrap().file, 0);
        // a matrix that only looks coupled is a simple package
        let zero = PACKAGE.replace("4n 1n 0", "4n 0 0");
        let flat = s.replace("[End]\n", &format!("{zero}[End]\n"));
        let flat = Ibis::read(flat.into_bytes()).unwrap();
        let c = flat.choose(&pin("1"), Corner::Typ, &[]).unwrap();
        assert_eq!(c.package.coupled, None);
    }

    #[test]
    fn buses_of_a_pin() {
        let head = "[Pin Mapping] pulldown_ref pullup_ref gnd_clamp_ref power_clamp_ref\n";
        let notes = |map: &str, extra: &str| {
            let s = file(&format!(
                "{head}{map}\n2 VSSQ VDDQ\nV1 NC VDDQ\nG1 VSSQ NC\n"
            ));
            let s = String::from_utf8(s.data.clone()).unwrap();
            let clamp = "[POWER Clamp]\n-1 1m NA NA\n1 0 NA NA\n";
            let s = s.replacen("[Pulldown]", &format!("{extra}{clamp}[Pulldown]"), 1);
            let f = Ibis::read(s.into_bytes()).unwrap();
            f.choose(&pin("1"), Corner::Typ, &[]).unwrap().notes
        };
        let n = notes("1 VSSQ VDDQ VSSQ VDDQ", "");
        assert_eq!(n.len(), 1, "{n:?}");
        assert!(
            n[0].contains("supply bus VDDQ (1 supply pins, 2 signal pins)"),
            "{n:?}"
        );
        assert!(
            n[0].contains("ground bus VSSQ (1 supply pins, 2 signal pins)"),
            "{n:?}"
        );
        let n = notes("1 VSSQ VDDQ VSSQ VDD", "");
        assert!(
            n[1].contains("pull-up on bus VDDQ, power clamp on bus VDD"),
            "{n:?}"
        );
        let n = notes("1 VSSQ NC VSSQ VDDQ", "");
        assert!(
            n[1].contains("the pull-up of this pin is not connected"),
            "{n:?}"
        );
        let n = notes("1 VSSQ VDDQ", "[POWER Clamp Reference] 1.8 1.7 1.9\n");
        assert!(n[1].contains("1.2 V and 1.8 V"), "{n:?}");
    }
}
