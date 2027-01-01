//! Ports of an S-parameter file by name:
//!
//! ```text
//! .snp BOARD "board.s50p" [ports="names.txt"]
//! X1 BOARD VIN=(in,0) VOUT=out "U1 VDD"=(a,b) 7=c [rest=open] [ref=node] [M=n]
//! ```
//!
//! `ports=` also takes the port maps that ADS writes beside its export.
//!
//! A bare number is a port number, anything in quotes a name. A wrong pad looks like a right result,
//! so all that is not certain is an error: unknown, shared, double and forgotten ports.

use crate::lex::{split_args, suggest};
use crate::source;

/// Name of each port, where it has one; or why the file has no names.
pub type Names = Result<Vec<Option<String>>, String>;
/// Port number and name, in the order of the file.
pub type Pairs = Vec<(usize, String)>;

fn tidy(s: &str) -> String {
    let words: Vec<&str> = s.split_whitespace().collect();
    let s = words.join(" ");
    let inner = |q: char| s.strip_prefix(q)?.strip_suffix(q);
    match inner('"').or_else(|| inner('\'')) {
        Some(s) => s.trim().to_string(),
        None => s,
    }
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The number at the start, and the rest.
fn number(s: &str) -> Option<(usize, &str)> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    Some((s[..end].parse().ok()?, &s[end..]))
}

/// The names in a comment line: `! Port[1] = x`, `! PORT1: x`, `!!!Port 1: x`, `! Ports: 1=x, 2=y`.
fn comment(line: &str) -> Option<Pairs> {
    let l = line.strip_prefix('!')?.trim_start_matches('!').trim_start();
    let (word, l) = l.split_at_checked(4)?;
    if !word.eq_ignore_ascii_case("port") {
        return None;
    }
    if let Some(l) = l.strip_prefix(['s', 'S']) {
        let l = l.trim_start().strip_prefix(':')?;
        let all = l.split(',').map(str::trim).filter(|p| !p.is_empty());
        return all
            .map(|p| {
                let (k, l) = number(p)?;
                Some((k, tidy(l.trim_start().strip_prefix('=')?)))
            })
            .collect();
    }
    let (k, l) = index(l)?;
    Some(vec![(k, tidy(l.trim_start().strip_prefix([':', '='])?))])
}

/// `[1]` or `1`, and the rest.
fn index(l: &str) -> Option<(usize, &str)> {
    let l = l.trim_start();
    let Some(l) = l.strip_prefix('[') else {
        return number(l);
    };
    let (k, l) = number(l.trim_start())?;
    Some((k, l.trim_start().strip_prefix(']')?))
}

/// The port map of a CITIfile that ADS writes: `#eesof Port[1] NAME`. Nothing else of it is read.
fn eesof(line: &str) -> Option<(usize, String)> {
    let l = line.strip_prefix("#eesof")?.trim_start();
    let (k, l) = index(l.strip_prefix("Port")?)?;
    Some((k, tidy(l)))
}

/// The port map of a `metadata.xml` of ADS: `<Port Name="VIN" Number="1"/>` in `<ActivePorts>`.
fn active_ports(text: &str) -> Pairs {
    let list = text.split_once("<ActivePorts>").map_or("", |t| t.1);
    let list = list.split_once("</ActivePorts>").map_or("", |t| t.0);
    let tag = |mut l: &str| {
        let (mut k, mut name) = (None, None);
        // attributes in any order; a value may hold every sign but its quotation mark
        while !l.trim_start().starts_with(['/', '>']) {
            let (key, v) = l.split_once('=')?;
            let v = v.trim_start();
            let q = v.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            let (v, more) = v[1..].split_once(q)?;
            match key.trim() {
                "Number" => k = v.trim().parse().ok(),
                "Name" => name = Some(tidy(&unescape(v))),
                _ => {}
            }
            l = more;
        }
        Some((k?, name?))
    };
    (list.split("<Port").skip(1))
        .filter(|l| l.starts_with(char::is_whitespace))
        .filter_map(tag)
        .collect()
}

fn unescape(s: &str) -> String {
    let s = s.replace("&lt;", "<").replace("&gt;", ">");
    let s = s.replace("&quot;", "\"").replace("&apos;", "'");
    s.replace("&amp;", "&")
}

/// The names that an S-parameter file gives in the comments before its data.
pub fn of_file(raw: &[u8]) -> Pairs {
    let mut out = Pairs::new();
    let mut keywords = false;
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    for l in raw.split(|c| matches!(c, b'\n' | b'\r')) {
        let l = l.trim_ascii();
        match l.first() {
            Some(b'!') => out.extend(comment(&source::decode(l).0).into_iter().flatten()),
            Some(b'[') if l.to_ascii_lowercase().starts_with(b"[network data]") => break,
            Some(b'[') => keywords = true,
            // (numbers before [Network Data] are reference impedances)
            Some(b'0'..=b'9' | b'+' | b'-' | b'.') if !keywords => break,
            _ => {}
        }
    }
    out.retain(|(_, name)| !name.is_empty());
    out
}

/// The file of `ports=`: lines `1 = VIN`, `1 VIN` or `1,VIN`, or a file of ADS, known by its content.
pub fn of_list(raw: &[u8]) -> Result<Pairs, String> {
    let text = source::decode(raw).0;
    let start = text.trim_start();
    let (ads, form) = if start.starts_with('<') {
        (
            active_ports(&text),
            "<Port Name=.. Number=../> in <ActivePorts>",
        )
    } else if start.starts_with("CITIFILE") {
        let all = text.lines().filter_map(|l| eesof(l.trim()));
        (all.collect(), "lines #eesof Port[1] NAME")
    } else {
        return own_list(&text);
    };
    match ads.is_empty() {
        true => Err(format!("no port names in it ({form})")),
        false => Ok(ads),
    }
}

fn own_list(text: &str) -> Result<Pairs, String> {
    let mut out = Pairs::new();
    for (i, l) in text.lines().enumerate() {
        let l = l.trim();
        if l.is_empty() || l.starts_with(['*', ';', '#', '!']) {
            continue;
        }
        let one = number(l).and_then(|(k, l)| {
            let l = l.strip_prefix(|c: char| c.is_whitespace() || matches!(c, '=' | ','))?;
            let name = tidy(l.trim_start().trim_start_matches(['=', ',']));
            (!name.is_empty()).then_some((k, name))
        });
        let Some(one) = one else {
            return Err(format!(
                "line {}: `{l}`: need a port number and its name, as in 1 = VIN",
                i + 1
            ));
        };
        out.push(one);
    }
    Ok(out)
}

/// The pairs as a list for `n` ports.
fn by_port(pairs: &Pairs, n: usize) -> Names {
    let mut out: Vec<Option<String>> = vec![None; n];
    for (k, name) in pairs {
        match k.checked_sub(1).and_then(|k| out.get_mut(k)) {
            None => {
                return Err(format!(
                    "port {k} has a name there, the file has {n} port(s)"
                ));
            }
            Some(Some(old)) if !same(old, name) => {
                return Err(format!("port {k} has two names there, {old} and {name}"));
            }
            Some(p) => *p = Some(name.clone()),
        }
    }
    Ok(out)
}

/// The names in the comments of a file with `n` ports.
pub fn own(pairs: &Pairs, n: usize) -> Names {
    if pairs.is_empty() {
        return Err("its comments give no port names".into());
    }
    by_port(pairs, n).map_err(|e| format!("the port names in its comments are not used: {e}"))
}

/// The names of the `ports=` file `list`, which must be complete and must not contradict `own`.
pub fn given(list: &Pairs, own: &Names, n: usize) -> Result<Vec<Option<String>>, String> {
    let v = by_port(list, n)?;
    for (k, name) in v.iter().enumerate() {
        let Some(name) = name else {
            return Err(format!("port {} of {n} has no name there", k + 1));
        };
        if let Ok(own) = own
            && let Some(own) = &own[k]
            && !same(own, name)
        {
            return Err(format!(
                "port {} is {name} there, but {own} in the S-parameter file",
                k + 1
            ));
        }
    }
    Ok(v)
}

/// `3 (VIN)`, or `3` without a name.
fn label(names: &Names, k: usize) -> String {
    match names.as_ref().ok().and_then(|v| v[k].as_ref()) {
        Some(name) => format!("{} ({name})", k + 1),
        None => (k + 1).to_string(),
    }
}

/// The first of these ports, and how many more there are.
pub fn some(names: &Names, ports: &[usize]) -> String {
    const MOST: usize = 12;
    let shown: Vec<String> = ports.iter().take(MOST).map(|&k| label(names, k)).collect();
    let more = match ports.len().saturating_sub(MOST) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    shown.join(", ") + &more
}

/// The wiring of a part for the log: `1 VIN = in, 2 VOUT = (a, b); open: 3 (x)`.
pub fn wiring(names: &Names, nodes: &[(String, String)], open: &[usize]) -> String {
    let v = names.as_deref().unwrap_or_default();
    let port = |(k, (p, n)): (usize, &(String, String))| {
        let name = v.get(k).and_then(|p| p.as_deref());
        let name = name.map_or(String::new(), |s| format!(" {s}"));
        match &n[..] {
            "0" => format!("{}{name} = {p}", k + 1),
            n => format!("{}{name} = ({p}, {n})", k + 1),
        }
    };
    let all = nodes.iter().enumerate().filter(|(k, _)| !open.contains(k));
    let mut out = all.map(port).collect::<Vec<_>>().join(", ");
    if !open.is_empty() {
        let sep = if out.is_empty() { "" } else { "; " };
        out += &format!("{sep}open: {}", some(names, open));
    }
    out
}

/// `key=value` with any key: its text, whether it was in quotes, the value.
fn pair(t: &str) -> Option<(&str, bool, &str)> {
    if let Some(q) = t.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        let (key, rest) = t[1..].split_once(q)?;
        return Some((key, true, rest.trim_start().strip_prefix('=')?.trim()));
    }
    let (key, v) = t.split_once('=')?;
    Some((key.trim(), false, v.trim()))
}

/// `t` is the first word after the name of the block: the ports are given by name.
pub fn is_named(t: &str) -> bool {
    pair(t).is_some()
}

/// The port that a key means, from 0.
fn port(names: &Names, n: usize, key: &str, quoted: bool) -> Result<usize, String> {
    let called = |key: &str| -> Vec<usize> {
        let v = names.as_deref().unwrap_or_default().iter().enumerate();
        v.filter(|(_, p)| p.as_ref().is_some_and(|p| same(p, key)))
            .map(|(k, _)| k)
            .collect()
    };
    if !quoted && let Some((k, "")) = number(key) {
        if !(1..=n).contains(&k) {
            return Err(format!("no port {k}: the file has ports 1 to {n}"));
        }
        return Ok(k - 1);
    }
    let v = names.as_ref().map_err(|e| {
        format!("no port {key}: {e}. Use port numbers (1=node), or ports=FILE on the .snp card")
    })?;
    let key = tidy(key);
    match called(&key)[..] {
        [k] => Ok(k),
        [] => {
            let low: Vec<String> = v.iter().flatten().map(|p| p.to_lowercase()).collect();
            let near = suggest(&key.to_lowercase(), low.iter().map(String::as_str));
            let near = near.and_then(|s| v.iter().flatten().find(|p| same(p, s)));
            let near = near.map_or(".".into(), |s| format!(", did you mean {s}?"));
            let all: Vec<usize> = (0..n).collect();
            Err(format!("no port {key}{near} Ports: {}", some(names, &all)))
        }
        [a, b, ..] => Err(format!(
            "ports {} and {} are both called {key}: use the numbers",
            a + 1,
            b + 1
        )),
    }
}

/// `n` or `(p, n)`.
fn nodes(v: &str) -> Option<(String, Option<String>)> {
    let inner = v.strip_prefix('(').and_then(|v| v.strip_suffix(')'));
    let all = split_args(inner.unwrap_or(v));
    if all
        .iter()
        .any(|x| x.is_empty() || x.contains(['=', '(', ')']))
    {
        return None;
    }
    match (&all[..], inner) {
        ([p], None) => Some((p.clone(), None)),
        ([p, n], Some(_)) => Some((p.clone(), Some(n.clone()))),
        _ => None,
    }
}

/// The words of an X line after the name of the block.
#[derive(Debug, Default)]
pub struct Wires {
    /// Nodes per port; the second one where it is written.
    pub nodes: Vec<Option<(String, Option<String>)>>,
    /// Ports that `rest=open` leaves open.
    pub open: Vec<usize>,
    pub reference: Option<String>,
    pub m: Option<String>,
}

pub fn wires(names: &Names, n: usize, toks: &[String]) -> Result<Wires, String> {
    let mut w = Wires {
        nodes: vec![None; n],
        ..Wires::default()
    };
    let mut rest = None;
    for t in toks {
        let (key, quoted, v) =
            pair(t).ok_or_else(|| format!("`{t}`: need PORT=node or PORT=(node,node)"))?;
        let low = key.to_ascii_lowercase();
        let own = match &low[..] {
            "m" if !quoted => Some(&mut w.m),
            "ref" if !quoted => Some(&mut w.reference),
            "rest" if !quoted => Some(&mut rest),
            _ => None,
        };
        if let Some(x) = own {
            if x.replace(v.to_string()).is_some() {
                return Err(format!("{key}= is there twice"));
            }
            continue;
        }
        let k = port(names, n, key, quoted)?;
        let two = nodes(v).ok_or_else(|| {
            format!("`{t}`: need one node (against ground or ref=) or a pair (node,node)")
        })?;
        if w.nodes[k].replace(two).is_some() {
            return Err(format!("port {} is wired twice", label(names, k)));
        }
    }
    if let Some(r) = &w.reference
        && !matches!(nodes(r), Some((_, None)))
    {
        return Err(format!("ref={r}: need one node"));
    }
    w.open = (0..n).filter(|&k| w.nodes[k].is_none()).collect();
    match rest {
        Some(r) if !r.eq_ignore_ascii_case("open") => Err(format!("rest={r}: only rest=open")),
        None if !w.open.is_empty() => Err(format!(
            "{} of {n} port(s) without a node: {}. Wire them, or write rest=open to leave them open",
            w.open.len(),
            some(names, &w.open)
        )),
        _ => Ok(w),
    }
}

/// How port `k` is written on an X line: its name, in quotes where needed, else its number.
fn key(names: &Names, k: usize) -> String {
    let v = names.as_deref().unwrap_or_default();
    let Some(Some(name)) = v.get(k) else {
        return (k + 1).to_string();
    };
    let twice = v.iter().flatten().filter(|p| same(p, name)).count() > 1;
    if twice || name.contains('"') {
        return (k + 1).to_string();
    }
    let word = crate::lex::kv(&format!("{name}=")).is_some() && !name.contains('#');
    if word && !["m", "ref", "rest"].contains(&&name.to_lowercase()[..]) {
        name.clone()
    } else {
        format!("\"{name}\"")
    }
}

/// `analyze sparam FILE --names`: number, name and reference impedance of every port, and the cards.
pub fn listing(file: &str, raw: &[u8], z0: &[f64]) -> String {
    let names = own(&of_file(raw), z0.len());
    let mut out = format!("{file}: {} port(s)\n", z0.len());
    if let Err(e) = &names {
        out += &format!("No names: {e}\n");
    }
    out += "\n port  ohm       name\n";
    for (k, z) in z0.iter().enumerate() {
        let name = names.as_ref().ok().and_then(|v| v[k].as_deref());
        let line = format!("{:5}  {z:<8}  {}", k + 1, name.unwrap_or("-"));
        out += &format!("{line}\n");
    }
    out += &format!(
        "\nTo wire it, put your nodes in place of p1, n1, ...: both pads of a port, or one node \
         against ground (1=p1).\n\n.snp PART \"{file}\"\nX1 PART\n"
    );
    for k in 0..z0.len() {
        out += &format!("+ {}=(p{1},n{1})\n", key(&names, k), k + 1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<String> {
        crate::lex::split_tokens(s)
    }

    #[test]
    fn names_in_comments() {
        let one = |l: &str| of_file(l.as_bytes());
        for l in [
            "! PORT2: U1 VDD",
            "! Port[2] = U1 VDD",
            "! PORT[2] =U1  VDD ",
            "!!!Port 2: U1 VDD",
            "! Port 2: \"U1 VDD\"",
            "! Ports: 2=U1 VDD",
        ] {
            assert_eq!(one(l), [(2, "U1 VDD".to_string())], "{l}");
        }
        for l in [
            "! Port impedance 50",
            "! Port[1]",
            "! Port[1] =",
            "! 1: a",
            "! Ports: two",
            "! Ports: 1=a, b",
            "Port[1] = a",
            "! Pört",
        ] {
            assert!(one(l).is_empty(), "{l}");
        }
        assert_eq!(one("! Ports: 1=a, 2=b c").len(), 2);
        // before the data only; the numbers of [Reference] are no data
        assert_eq!(one("!Port1:a\r\n# hz\r\n1 0 0\r\n!Port1:b").len(), 1);
        let v2 = "[Version] 2.0\n[Reference]\n50 50\n! Port1: a\n[Network Data]\n! Port2: b";
        assert_eq!(one(v2).len(), 1);
        let e = |s: &str| own(&of_file(s.as_bytes()), 2).unwrap_err();
        assert!(e("! Port3: a").contains("has 2 port(s)"));
        assert!(e("! Port1: a\n! Port1: b").contains("two names there, a and b"));
        assert!(own(&of_file(b"! Port1: a\n! Port1: A"), 2).is_ok());
    }

    #[test]
    fn names_in_a_list() {
        let l = of_list(b"* c\n1 = VIN\n2,U1 VDD\n; c\n3 X\n4 , y\n").unwrap();
        let names: Vec<&str> = l.iter().map(|p| &p.1[..]).collect();
        assert_eq!(names, ["VIN", "U1 VDD", "X", "y"]);
        for bad in ["VIN", "1", "1VIN", "1 ="] {
            assert!(of_list(bad.as_bytes()).is_err(), "{bad}");
        }
        let no = Err(String::new());
        assert!(given(&l, &no, 4).is_ok());
        assert!(given(&l, &no, 5).unwrap_err().contains("port 5 of 5"));
        assert!(given(&l, &no, 3).unwrap_err().contains("port 4"));
        let own: Names = Ok(vec![Some("vin".into()), None, Some("Z".into()), None]);
        let e = given(&l, &own, 4).unwrap_err();
        assert_eq!(e, "port 3 is X there, but Z in the S-parameter file");
    }

    #[test]
    fn names_in_files_of_ads() {
        let want = [(1, "VIN".to_string()), (2, "a<b> & \"c\"'".to_string())];
        let cti = "CITIFILE A.01.01\n# FEM\nNAME DATA\n#eesof Port[1] VIN\r\n#eesof Port[2] a<b> & \"c\"'\n\
                   VAR freq MAG 1\nDATA S[1,1] RI\nBEGIN\n1,0\nEND\n";
        assert_eq!(of_list(cti.as_bytes()).unwrap(), want);
        let xml = "<!DOCTYPE X>\n<X><Port Name=\"no\" Number=\"9\"/><ActivePorts>\n<PortList>\n\
                   <Port Name=\"VIN\" Number=\"1\"/></PortList><PortList>\n\
                   <Port Number = '2'\n Kind=\"a>b\" Name=\"a&lt;b&gt; &amp; &quot;c&quot;&apos;\" />\
                   </PortList></ActivePorts><Port Name=\"no\" Number=\"8\"/></X>";
        assert_eq!(of_list(xml.as_bytes()).unwrap(), want);
        for bad in ["CITIFILE A.01.01\nNAME DATA\n", "<X><ActivePorts/></X>"] {
            assert!(
                of_list(bad.as_bytes())
                    .unwrap_err()
                    .contains("no port names")
            );
        }
        assert_eq!(unescape("&amp;lt;"), "&lt;");
        let l = of_file(b"! x\n! Ports: 1=VIN, 2=U1 VDD\n[Version] 2.0\n# Hz S RI R 50\n");
        assert_eq!(l.len(), 2);
    }

    #[test]
    fn words_of_the_x_line() {
        let v = ["VIN", "U1 VDD", "twin", "TWIN", "5", "M", "a+b"];
        let names: Names = Ok(v.iter().map(|s| Some(s.to_string())).collect());
        let w = |s: &str| wires(&names, 7, &toks(s));
        let x = w("vin = (a, b) \"u1  vdd\"=c 3=d 4=e \"5\"=f 6=g 'A+B'=h M=2 ref=r").unwrap();
        assert_eq!(x.nodes[0], Some(("a".into(), Some("b".into()))));
        assert_eq!(x.nodes[1], Some(("c".into(), None)));
        assert_eq!(
            (x.m.as_deref(), x.reference.as_deref()),
            (Some("2"), Some("r"))
        );
        assert!(x.open.is_empty() && x.nodes[6].is_some());
        assert_eq!(w("a+b=x rest=OPEN").unwrap().open.len(), 6);
        for (s, words) in [
            (
                "vni=a",
                "no port vni, did you mean VIN? Ports: 1 (VIN), 2 (U1 VDD)",
            ),
            ("vin=a 1=b", "port 1 (VIN) is wired twice"),
            (
                "vin=a",
                "6 of 7 port(s) without a node: 2 (U1 VDD), 3 (twin)",
            ),
            ("twin=a", "ports 3 and 4 are both called twin"),
            ("8=a", "ports 1 to 7"),
            ("0=a", "ports 1 to 7"),
            ("vin=a rest=short", "only rest=open"),
            ("vin=a rest=open rest=open", "rest= is there twice"),
            ("vin=(a,b,c)", "a pair"),
            ("vin=(a)", "a pair"),
            ("vin=a,b", "a pair"),
            ("vin=", "a pair"),
            ("vin=a, u=b", "a pair"),
            ("vin=a b", "`b`"),
            ("vin=a ref=(a,b) rest=open", "ref=(a,b)"),
        ] {
            let e = w(s).unwrap_err();
            assert!(e.contains(words), "{s}\nwant: {words}\ngot: {e}");
        }
        let none: Names = Err("why".into());
        assert!(
            wires(&none, 2, &toks("vin=a 2=b"))
                .unwrap_err()
                .contains("why")
        );
        assert!(wires(&none, 2, &toks("1=a 2=b")).is_ok());
        // a bare number is the number, also where another port is called so
        let turned: Names = Ok(vec![Some("2".into()), Some("1".into())]);
        let x = wires(&turned, 2, &toks("1=a 2=b")).unwrap();
        assert_eq!(x.nodes[0], Some(("a".into(), None)));
        let x = wires(&turned, 2, &toks("\"1\"=a \"2\"=b")).unwrap();
        assert_eq!(x.nodes[1], Some(("a".into(), None)));
    }

    /// The X line of the listing reads back as every port at its own nodes.
    #[test]
    fn the_listing_is_a_deck() {
        let raw = "! Port1: VIN\n! Port2: U1 VDD\n! Port3: x\n! Port4: X\n! Port5: 1\n! Port6: m\n\
                   ! Port8: a\"b\n";
        let l = listing("b.s8p", raw.as_bytes(), &[50.0; 8]);
        let x = l.split("X1 PART\n").nth(1).unwrap().replace("+ ", " ");
        assert!(
            x.contains(" VIN=(p1,n1)\n \"U1 VDD\"=(p2,n2)\n 3=(p3,n3)"),
            "{l}"
        );
        let names = own(&of_file(raw.as_bytes()), 8);
        let w = wires(&names, 8, &toks(&x)).unwrap();
        for (k, two) in w.nodes.iter().enumerate() {
            let own = (format!("p{}", k + 1), Some(format!("n{}", k + 1)));
            assert_eq!(two.as_ref(), Some(&own));
        }
    }
}
