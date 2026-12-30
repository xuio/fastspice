//! Command-line presentation: the option tables every `--help` text, the shell
//! completions and the did-you-mean hints are generated from, plus the help renderer, the
//! usage-error format and TTY-only styling. No parsing lives here: each command keeps its own
//! hand-rolled parser; the tables only describe it (a unit test per command checks that every
//! flag a table lists is one its parser accepts).
//!
//! Output rules: help goes to stdout, wrapped at 80 columns unless stdout is a terminal (then
//! `COLUMNS`, clamped to 60..=100); bold headings and a red `error:` only on a terminal and
//! without `NO_COLOR` (and not with `TERM=dumb`). Non-terminal output is plain and stable.

use std::fmt::Write as _;
use std::io::IsTerminal as _;

/// Where an option's value or a positional argument completes from (shell completions).
#[derive(Clone, Copy)]
pub enum Comp {
    /// A flag without a value.
    Flag,
    /// A free value (no completion).
    Free,
    /// One of these words.
    Values(&'static [&'static str]),
    /// One of the words this function returns (computed from a catalogue, never typed twice).
    Dyn(fn() -> Vec<String>),
    /// A file matching this zsh glob, e.g. `*.raw`; directories are always offered.
    Glob(&'static str),
    /// Any file.
    File,
    /// A directory.
    Dir,
}

/// Deck files: the extensions a SPICE netlist usually has.
pub const DECK_GLOB: &str = "*.(net|cir|sp|spi|ckt|asc|NET|CIR|SP|SPI|CKT|ASC)";
/// A `.raw` file.
pub const RAW_GLOB: &str = "*.(raw|RAW)";
/// A `.raw` file or a deck.
pub const RAW_OR_DECK_GLOB: &str = "*.(raw|net|cir|sp|spi|ckt|asc|RAW|NET|CIR|SP|SPI|CKT|ASC)";

/// One option: its spellings (`-j, --jobs`), its value placeholder (empty: a flag), the help
/// text and how the value completes.
#[derive(Clone, Copy)]
pub struct Opt {
    pub flags: &'static str,
    pub value: &'static str,
    pub help: &'static str,
    pub comp: Comp,
    /// May be given more than once.
    pub multi: bool,
}

/// A flag without a value.
pub const fn flag(flags: &'static str, help: &'static str) -> Opt {
    Opt {
        flags,
        value: "",
        help,
        comp: Comp::Flag,
        multi: false,
    }
}

/// An option with a value.
pub const fn opt(flags: &'static str, value: &'static str, comp: Comp, help: &'static str) -> Opt {
    Opt {
        flags,
        value,
        help,
        comp,
        multi: false,
    }
}

impl Opt {
    /// The same option, repeatable.
    pub const fn multi(mut self) -> Opt {
        self.multi = true;
        self
    }

    /// The spellings, e.g. `["-j", "--jobs"]`.
    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        self.flags.split(", ").map(str::trim)
    }

    fn left(&self) -> String {
        if self.value.is_empty() {
            self.flags.to_string()
        } else {
            format!("{} {}", self.flags, self.value)
        }
    }
}

/// A titled group of options (or of plain two-column rows, e.g. kinds).
pub struct Section {
    pub title: &'static str,
    pub opts: &'static [Opt],
}

/// A positional argument (completions; the usage line documents it for humans).
pub struct Pos {
    pub name: &'static str,
    pub comp: Comp,
    /// Repeats to the end of the line.
    pub rest: bool,
}

/// One command's help: the source of its `--help`, its completions and its known flags.
pub struct Help {
    /// `run`, `emi`, `analyze power`, ...
    pub name: &'static str,
    /// The one-line summary (the command table of the overview, completions).
    pub summary: &'static str,
    /// The usage lines without the leading `fastspice ` (the first is prefixed `Usage: `).
    pub usage: &'static [&'static str],
    /// Paragraphs (blank-line separated in the source: `\n\n`), wrapped to the width; one that
    /// starts with two spaces keeps its lines.
    pub about: &'static str,
    pub positionals: &'static [Pos],
    pub sections: &'static [Section],
    /// `(command line, what it does)`.
    pub examples: &'static [(&'static str, &'static str)],
    /// `(code, meaning)`.
    pub exit_codes: &'static [(&'static str, &'static str)],
    /// Not in the overview's command table (still has its own help and completions).
    pub hidden: bool,
    /// Takes every option of this command too (`batch` takes `run`'s).
    pub extends: Option<&'static Help>,
}

impl std::fmt::Debug for Help {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Help({})", self.name)
    }
}

impl Help {
    /// Every flag spelling of every section.
    pub fn flags(&self) -> Vec<&'static str> {
        let mut v: Vec<&'static str> = self
            .all_opts()
            .filter(|o| o.flags.starts_with('-'))
            .flat_map(Opt::names)
            .collect();
        let mut seen = std::collections::HashSet::new();
        v.retain(|f| seen.insert(*f));
        v
    }

    /// The options of every section, the extended command's included.
    pub fn all_opts(&self) -> impl Iterator<Item = &'static Opt> + '_ {
        let own = self.sections.iter().flat_map(|s| s.opts.iter());
        let ext = self
            .extends
            .into_iter()
            .flat_map(|h| h.sections.iter().flat_map(|s| s.opts.iter()));
        own.chain(ext)
    }

    /// The rendered help at `width` columns.
    pub fn render(&self, width: usize) -> String {
        let st = Style::stdout();
        let mut out = String::new();
        for (i, u) in self.usage.iter().enumerate() {
            let lead = if i == 0 {
                st.bold("Usage:")
            } else {
                "      ".to_string()
            };
            let _ = writeln!(out, "{lead} fastspice {u}");
        }
        for p in self.about.split("\n\n") {
            out.push('\n');
            if p.starts_with("  ") {
                let _ = writeln!(out, "{p}");
                continue;
            }
            for l in wrap(&p.replace('\n', " "), width) {
                let _ = writeln!(out, "{l}");
            }
        }
        for s in self.sections {
            out.push('\n');
            let _ = writeln!(out, "{}", st.bold(&format!("{}:", s.title)));
            two_columns(&mut out, s.opts.iter().map(|o| (o.left(), o.help)), width);
        }
        if !self.examples.is_empty() {
            out.push('\n');
            let _ = writeln!(out, "{}", st.bold("Examples:"));
            for (cmd, what) in self.examples {
                for l in wrap(what, width.saturating_sub(2)) {
                    let _ = writeln!(out, "  # {l}");
                }
                let _ = writeln!(out, "  fastspice {cmd}");
            }
        }
        if !self.exit_codes.is_empty() {
            out.push('\n');
            let _ = writeln!(out, "{}", st.bold("Exit codes:"));
            two_columns(
                &mut out,
                self.exit_codes.iter().map(|(c, m)| (c.to_string(), *m)),
                width,
            );
        }
        out
    }
}

/// Rows `  LEFT  text` with the text wrapped in its column; a left side wider than the column
/// puts its text on the next line.
pub fn two_columns<'a>(
    out: &mut String,
    rows: impl Iterator<Item = (String, &'a str)> + Clone,
    width: usize,
) {
    const MAX_LEFT: usize = 24;
    let left = rows
        .clone()
        .map(|(l, _)| l.chars().count())
        .filter(|&n| n <= MAX_LEFT)
        .max()
        .unwrap_or(0);
    let col = 2 + left + 2;
    let text_w = width.saturating_sub(col).max(20);
    for (l, text) in rows {
        let lines = wrap(text, text_w);
        let n = l.chars().count();
        let mut lines = lines.into_iter();
        if n <= left {
            let first = lines.next().unwrap_or_default();
            let _ = writeln!(out, "  {l:<left$}  {first}");
        } else {
            let _ = writeln!(out, "  {l}");
        }
        for t in lines {
            let _ = writeln!(out, "{:col$}{t}", "");
        }
    }
}

/// Greedy word wrap at `width` columns (a word longer than the width stays whole).
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![];
    let mut cur = String::new();
    for w in text.split_whitespace() {
        if !cur.is_empty() && cur.chars().count() + 1 + w.chars().count() > width {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(w);
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

/// The help width: 80, or `COLUMNS` (60..=100) when stdout is a terminal.
pub fn help_width() -> usize {
    if !std::io::stdout().is_terminal() {
        return 80;
    }
    std::env::var("COLUMNS")
        .ok()
        .and_then(|c| c.trim().parse::<usize>().ok())
        .map_or(80, |c| c.clamp(60, 100))
}

/// Styling of one stream: bold / red only on a terminal without `NO_COLOR` or `TERM=dumb`.
#[derive(Clone, Copy)]
pub struct Style(bool);

impl Style {
    fn of(tty: bool) -> Style {
        let off = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
            || std::env::var_os("TERM").is_some_and(|t| t == "dumb");
        Style(tty && !off)
    }

    pub fn stdout() -> Style {
        Style::of(std::io::stdout().is_terminal())
    }

    pub fn stderr() -> Style {
        Style::of(std::io::stderr().is_terminal())
    }

    pub fn plain() -> Style {
        Style(false)
    }

    pub fn bold(self, s: &str) -> String {
        self.paint("1", s)
    }

    pub fn red(self, s: &str) -> String {
        self.paint("1;31", s)
    }

    pub fn yellow(self, s: &str) -> String {
        self.paint("1;33", s)
    }

    fn paint(self, code: &str, s: &str) -> String {
        if self.0 {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
}

/// A usage error as printed: `error: MSG` (its own `  hint:` lines kept), then the pointer
/// to the command's help. `cmd` is the command after `fastspice` (empty: the top level).
/// Always plain (the text also reaches the Python API's exceptions); [`eprint`] adds the colour.
pub fn usage_error(cmd: &str, msg: &str) -> String {
    let help = if cmd.is_empty() {
        "fastspice --help".to_string()
    } else {
        format!("fastspice {cmd} --help")
    };
    format!("error: {msg}\nRun '{help}' for usage.\n")
}

/// Print `text` on stderr, an `error:` / `  hint:` at a line start styled on a terminal.
pub fn eprint(text: &str) {
    let st = Style::stderr();
    if !st.0 {
        eprint!("{text}");
        return;
    }
    let mut s = String::with_capacity(text.len() + 16);
    for l in text.split_inclusive('\n') {
        if let Some(r) = l.strip_prefix("error:") {
            s.push_str(&st.red("error:"));
            s.push_str(r);
        } else if let Some(r) = l.strip_prefix("  hint:") {
            s.push_str("  ");
            s.push_str(&st.yellow("hint:"));
            s.push_str(r);
        } else {
            s.push_str(l);
        }
    }
    eprint!("{s}");
}

/// `unknown option 'X'` plus a did-you-mean hint from `known` (the command's table).
pub fn unknown_option<'a>(opt: &str, known: impl IntoIterator<Item = &'a str>) -> String {
    let flag = opt.split_once('=').map_or(opt, |(f, _)| f);
    match suggest(flag, known) {
        Some(s) => format!("unknown option '{opt}'\n  hint: did you mean '{s}'?"),
        None => format!("unknown option '{opt}'"),
    }
}

/// The closest of `candidates` to `word` (edit distance at most 2, and less than a third of
/// the word's length + 1); ties keep the first.
pub fn suggest<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (word.chars().count() / 3 + 1).min(2);
    let mut best: Option<(usize, &str)> = None;
    for c in candidates {
        let d = edit_distance(word, c);
        if d <= limit && best.is_none_or(|(b, _)| d < b) {
            best = Some((d, c));
        }
    }
    best.map(|(_, c)| c)
}

/// Optimal-string-alignment distance (adjacent swaps count 1).
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, v) in d[0].iter_mut().enumerate() {
        *v = j;
    }

    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut v = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                v = v.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = v;
        }
    }
    d[a.len()][b.len()]
}

// ---- shell completions -------------------------------------------------------------------

/// A completion's short description: the help text up to its first `;`, `(` or sentence end,
/// at most 60 characters, without characters zsh's specs treat specially.
fn short(help: &str) -> String {
    let mut end = help.len();
    for pat in ["; ", " (", ". ", ": "] {
        if let Some(i) = help.find(pat) {
            end = end.min(i);
        }
    }
    let s: String = help[..end]
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | ':' | '\'' | '`' | '"' | '\\' | '$'))
        .collect();
    let s = s.trim().trim_end_matches('.');
    if s.chars().count() > 60 {
        let mut t: String = s.chars().take(57).collect();
        t.push_str("...");
        t
    } else {
        s.to_string()
    }
}

/// The zsh action of a value completion.
fn zsh_action(c: Comp) -> String {
    match c {
        Comp::Flag | Comp::Free => " ".into(),
        Comp::Values(v) => format!("({})", v.join(" ")),
        Comp::Dyn(f) => format!("({})", f().join(" ")),
        Comp::Glob(g) => format!("_files -g \"{g}\""),
        Comp::File => "_files".into(),
        Comp::Dir => "_files -/".into(),
    }
}

/// One `_arguments` spec per option.
fn zsh_opt(o: &Opt) -> String {
    let names: Vec<&str> = o.names().collect();
    let desc = short(o.help);
    let value = match o.comp {
        Comp::Flag => String::new(),
        c => {
            let v: String = o
                .value
                .chars()
                .filter(|c| !matches!(c, ':' | '\''))
                .collect();
            format!(
                ":{}:{}",
                if v.is_empty() { "value" } else { &v },
                zsh_action(c)
            )
        }
    };
    let star = if o.multi { "*" } else { "" };
    if names.len() == 1 {
        format!("'{star}{}[{desc}]{value}'", names[0])
    } else {
        let excl = if o.multi {
            String::new()
        } else {
            format!("({})", names.join(" "))
        };
        format!("'{star}{excl}'{{{}}}'[{desc}]{value}'", names.join(","))
    }
}

fn zsh_fn_name(h: &Help) -> String {
    format!("_fastspice_{}", h.name.replace([' ', '-'], "_"))
}

/// The `_arguments` function of one command.
fn zsh_command(h: &Help) -> String {
    let mut specs = vec!["'(- *)'{-h,--help}'[show help]'".to_string()];
    let mut seen = std::collections::BTreeSet::new();
    for o in h.all_opts() {
        if !o.flags.starts_with('-') || !seen.insert(o.flags) {
            continue;
        }
        if o.names().any(|n| n == "-h" || n == "--help") {
            continue;
        }
        specs.push(zsh_opt(o));
    }
    for (i, p) in h.positionals.iter().enumerate() {
        let name: String = p.name.chars().filter(|c| *c != ':').collect();
        let action = zsh_action(p.comp);
        if p.rest {
            specs.push(format!("'*:{name}:{action}'"));
        } else {
            specs.push(format!("'{}:{name}:{action}'", i + 1));
        }
    }
    let mut s = format!("{}() {{\n  _arguments -s -S \\\n", zsh_fn_name(h));
    for (i, sp) in specs.iter().enumerate() {
        let tail = if i + 1 == specs.len() { "" } else { " \\" };
        let _ = writeln!(s, "    {sp}{tail}");
    }
    s.push_str("}\n");
    s
}

/// The zsh completion script for `commands` (the first is the default command: what a first
/// argument that is no command name runs) and the top-level `top` options.
/// `subs` maps a command to its own subcommands (e.g. `analyze` -> its kinds' helps): the
/// second word then picks the sub-help.
pub fn zsh(commands: &[&Help], subs: &[(&str, &[&Help])], top: &[Opt]) -> String {
    let mut s = String::from(
        "#compdef fastspice\n\
         # zsh completion for fastspice (generated by `fastspice completions zsh`)\n\n",
    );
    for h in commands
        .iter()
        .chain(subs.iter().flat_map(|(_, v)| v.iter()))
    {
        s.push_str(&zsh_command(h));
        s.push('\n');
    }
    // the command list with descriptions
    s.push_str("_fastspice_commands() {\n  local -a cmds\n  cmds=(\n");
    for h in commands.iter().filter(|h| !h.hidden) {
        let _ = writeln!(s, "    '{}:{}'", h.name, short(h.summary));
    }
    s.push_str("  )\n  _describe -t commands 'fastspice command' cmds\n}\n\n");
    let default = zsh_fn_name(commands[0]);
    s.push_str("_fastspice() {\n  if (( CURRENT == 2 )); then\n");
    let _ = writeln!(
        s,
        "    if [[ $PREFIX == -* ]]; then\n      _arguments -s \\"
    );
    for o in top {
        let _ = writeln!(s, "        {} \\", zsh_opt(o));
    }
    let _ = writeln!(s, "        && return\n      {default}; return\n    fi");
    let _ = writeln!(
        s,
        "    _alternative 'commands:command:_fastspice_commands' \
         'decks:deck:_files -g \"{DECK_GLOB}\"'\n    return\n  fi"
    );
    s.push_str("  case $words[2] in\n");
    for h in commands.iter().skip(1) {
        let fname = zsh_fn_name(h);
        if let Some((_, kinds)) = subs.iter().find(|(n, _)| *n == h.name) {
            let _ = writeln!(s, "    {})\n      if (( CURRENT > 3 )); then", h.name);
            s.push_str("        case $words[3] in\n");
            for k in kinds.iter() {
                let kind = k.name.rsplit(' ').next().unwrap_or(k.name);
                let _ = writeln!(
                    s,
                    "          {kind}) shift 2 words; (( CURRENT -= 2 )); {}; return ;;",
                    zsh_fn_name(k)
                );
            }
            s.push_str("        esac\n      fi\n");
            let _ = writeln!(s, "      shift words; (( CURRENT-- )); {fname} ;;");
        } else {
            let _ = writeln!(
                s,
                "    {})\n      shift words; (( CURRENT-- )); {fname} ;;",
                h.name
            );
        }
    }
    let _ = writeln!(s, "    *) {default} ;;\n  esac\n}}\n");
    s.push_str("if [[ $zsh_eval_context[-1] == loadautofunc ]]; then\n  _fastspice \"$@\"\nelse\n  compdef _fastspice fastspice\nfi\n");
    s
}

/// A bash completion script from the same tables: commands, per-command flags, flag values
/// with a fixed word list, and files elsewhere.
pub fn bash(commands: &[&Help], top: &[Opt]) -> String {
    let mut s = String::from(
        "# bash completion for fastspice (generated by `fastspice completions bash`)\n\
         _fastspice() {\n  local cur prev cmd\n  cur=\"${COMP_WORDS[COMP_CWORD]}\"\n  \
         prev=\"${COMP_WORDS[COMP_CWORD-1]}\"\n  cmd=\"${COMP_WORDS[1]}\"\n",
    );
    let names: Vec<&str> = commands
        .iter()
        .filter(|h| !h.hidden)
        .map(|h| h.name)
        .collect();
    let top_flags: Vec<&str> = top.iter().flat_map(Opt::names).collect();
    let _ = writeln!(
        s,
        "  if [[ $COMP_CWORD -eq 1 ]]; then\n    if [[ $cur == -* ]]; then\n      \
         COMPREPLY=($(compgen -W \"{} {}\" -- \"$cur\"))\n    else\n      \
         COMPREPLY=($(compgen -W \"{}\" -- \"$cur\") $(compgen -f -- \"$cur\"))\n    fi\n    \
         return\n  fi",
        top_flags.join(" "),
        commands[0].flags().join(" "),
        names.join(" ")
    );
    // values of options with a word list
    s.push_str("  case $prev in\n");
    let mut seen = std::collections::BTreeSet::new();
    for o in commands
        .iter()
        .flat_map(|h| h.sections.iter())
        .flat_map(|x| x.opts.iter())
    {
        if let Comp::Values(v) = o.comp
            && seen.insert(o.flags)
        {
            let _ = writeln!(
                s,
                "    {}) COMPREPLY=($(compgen -W \"{}\" -- \"$cur\")); return ;;",
                o.names().collect::<Vec<_>>().join("|"),
                v.join(" ")
            );
        }
    }
    s.push_str("  esac\n  local flags\n  case $cmd in\n");
    for h in commands.iter().skip(1) {
        let _ = writeln!(s, "    {}) flags=\"{}\" ;;", h.name, h.flags().join(" "));
    }
    let _ = writeln!(
        s,
        "    *) flags=\"{}\" ;;\n  esac",
        commands[0].flags().join(" ")
    );
    s.push_str(
        "  if [[ $cur == -* ]]; then\n    COMPREPLY=($(compgen -W \"$flags --help\" -- \"$cur\"))\n  \
         else\n    COMPREPLY=($(compgen -f -- \"$cur\"))\n  fi\n}\n\
         complete -o filenames -F _fastspice fastspice\n",
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions() {
        let known = ["--jobs", "--jobs-mem", "--lib", "--no-raw", "--dialect"];
        assert_eq!(suggest("--jbos", known), Some("--jobs"));
        assert_eq!(suggest("--job", known), Some("--jobs"));
        assert_eq!(suggest("--no-rae", known), Some("--no-raw"));
        assert_eq!(suggest("--xyz", known), None);
        assert_eq!(suggest("emj", ["emi", "fft", "id"]), Some("emi"));
        assert_eq!(suggest("x", ["id"]), None);
    }

    #[test]
    fn wrapping() {
        assert_eq!(wrap("a bb ccc dddd", 6), vec!["a bb", "ccc", "dddd"]);
        assert_eq!(wrap("", 10), vec![""]);
        let mut out = String::new();
        two_columns(
            &mut out,
            [
                ("-a".to_string(), "one two three four five six"),
                ("--bb X".into(), "x"),
            ]
            .into_iter(),
            30,
        );
        assert_eq!(
            out,
            "  -a      one two three four\n          five six\n  --bb X  x\n"
        );
    }

    #[test]
    fn error_format() {
        let e = usage_error("", &unknown_option("--jbos", ["--jobs"]));
        assert_eq!(
            e,
            "error: unknown option '--jbos'\n  hint: did you mean '--jobs'?\n\
             Run 'fastspice --help' for usage.\n"
        );
        assert!(usage_error("emi", "x").ends_with("'fastspice emi --help' for usage.\n"));
    }

    #[test]
    fn short_descriptions() {
        assert_eq!(short("threads: N, auto (default)"), "threads");
        assert_eq!(short("a [b] c's; more"), "a b cs");
    }
}
