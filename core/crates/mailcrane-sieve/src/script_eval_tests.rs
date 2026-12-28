//! #3112: the compiled script runs the rules as the device does. A small
//! evaluator for the Sieve this module writes (RFC 5228 commands and tests,
//! RFC 5232 flags) runs each script on test messages; the expected flags
//! and folder of every row are written by hand from the rules' meaning:
//! flags add up, the first move wins, a stop rule ends the run.

use super::*;
use std::collections::BTreeSet;

const ALL: Extensions = Extensions {
    fileinto: true,
    imap4flags: true,
    unicode_casemap: false,
};

// ---- the evaluator -------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Id(String),
    Tag(String),
    Str(String),
    Sym(char),
}

fn lex(s: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            c if c.is_whitespace() => {}
            '#' => {
                for c in it.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                let mut v = String::new();
                while let Some(c) = it.next() {
                    match c {
                        '"' => break,
                        '\\' => v.extend(it.next()),
                        c => v.push(c),
                    }
                }
                out.push(Tok::Str(v));
            }
            ':' => {
                let mut v = String::new();
                while let Some(&c) = it.peek() {
                    if !(c.is_ascii_alphanumeric() || c == '_') {
                        break;
                    }
                    v.push(c);
                    it.next();
                }
                out.push(Tok::Tag(v));
            }
            c if c.is_ascii_alphabetic() => {
                let mut v = String::from(c);
                while let Some(&c) = it.peek() {
                    if !(c.is_ascii_alphanumeric() || c == '_') {
                        break;
                    }
                    v.push(c);
                    it.next();
                }
                out.push(Tok::Id(v));
            }
            c => out.push(Tok::Sym(c)),
        }
    }
    out
}

#[derive(Debug, Clone)]
enum Arg {
    Tag(String),
    List(Vec<String>),
}

#[derive(Debug, Clone)]
enum Cond {
    Not(Box<Cond>),
    All(Vec<Cond>),
    Any(Vec<Cond>),
    Const(bool),
    Prim(String, Vec<Arg>),
}

#[derive(Debug, Clone)]
enum Cmd {
    If(Vec<(Cond, Vec<Cmd>)>),
    Act(String, Vec<Arg>),
}

struct Parser {
    toks: Vec<Tok>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at)
    }
    fn next(&mut self) -> Tok {
        let t = self.toks[self.at].clone();
        self.at += 1;
        t
    }
    fn sym(&mut self, c: char) {
        assert_eq!(self.next(), Tok::Sym(c), "at token {}", self.at);
    }
    fn args(&mut self) -> Vec<Arg> {
        let mut out = Vec::new();
        loop {
            match self.peek().cloned() {
                Some(Tok::Tag(t)) => {
                    self.next();
                    out.push(Arg::Tag(t));
                }
                Some(Tok::Str(s)) => {
                    self.next();
                    out.push(Arg::List(vec![s]));
                }
                Some(Tok::Sym('[')) => {
                    self.next();
                    let mut list = Vec::new();
                    loop {
                        match self.next() {
                            Tok::Str(s) => list.push(s),
                            Tok::Sym(',') => {}
                            Tok::Sym(']') => break,
                            t => panic!("bad list item {t:?}"),
                        }
                    }
                    out.push(Arg::List(list));
                }
                _ => return out,
            }
        }
    }
    fn cond(&mut self) -> Cond {
        let Tok::Id(name) = self.next() else {
            panic!("test expected at {}", self.at)
        };
        match name.as_str() {
            "not" => Cond::Not(Box::new(self.cond())),
            "true" => Cond::Const(true),
            "false" => Cond::Const(false),
            "allof" | "anyof" => {
                self.sym('(');
                let mut list = vec![self.cond()];
                while self.peek() == Some(&Tok::Sym(',')) {
                    self.next();
                    list.push(self.cond());
                }
                self.sym(')');
                if name == "allof" {
                    Cond::All(list)
                } else {
                    Cond::Any(list)
                }
            }
            _ => Cond::Prim(name, self.args()),
        }
    }
    fn block(&mut self) -> Vec<Cmd> {
        self.sym('{');
        let mut out = Vec::new();
        while self.peek() != Some(&Tok::Sym('}')) {
            out.push(self.command());
        }
        self.sym('}');
        out
    }
    fn command(&mut self) -> Cmd {
        let Tok::Id(name) = self.next() else {
            panic!("command expected at {}", self.at)
        };
        if name == "if" {
            let mut arms = vec![(self.cond(), self.block())];
            loop {
                match self.peek() {
                    Some(Tok::Id(k)) if k == "elsif" => {
                        self.next();
                        arms.push((self.cond(), self.block()));
                    }
                    Some(Tok::Id(k)) if k == "else" => {
                        self.next();
                        arms.push((Cond::Const(true), self.block()));
                        break;
                    }
                    _ => break,
                }
            }
            return Cmd::If(arms);
        }
        let args = self.args();
        self.sym(';');
        Cmd::Act(name, args)
    }
}

fn parse(script: &str) -> Vec<Cmd> {
    let mut p = Parser {
        toks: lex(script),
        at: 0,
    };
    let mut out = Vec::new();
    while p.peek().is_some() {
        out.push(p.command());
    }
    out
}

/// `:matches` with `*`, `?` and `\` (RFC 5228 §2.7.1).
fn glob(pat: &[char], s: &[char]) -> bool {
    match pat.split_first() {
        None => s.is_empty(),
        Some(('*', rest)) => (0..=s.len()).any(|i| glob(rest, &s[i..])),
        Some(('?', rest)) => !s.is_empty() && glob(rest, &s[1..]),
        Some(('\\', rest)) if !rest.is_empty() => {
            !s.is_empty() && s[0] == rest[0] && glob(&rest[1..], &s[1..])
        }
        Some((c, rest)) => !s.is_empty() && s[0] == *c && glob(rest, &s[1..]),
    }
}

fn compare(how: &str, value: &str, key: &str) -> bool {
    let (v, k) = (value.to_lowercase(), key.to_lowercase());
    match how {
        "is" => v == k,
        "matches" => glob(
            &k.chars().collect::<Vec<_>>(),
            &v.chars().collect::<Vec<_>>(),
        ),
        _ => v.contains(&k),
    }
}

type Message<'a> = &'a [(&'a str, &'a str)];

struct Run {
    flags: Vec<String>,
    /// Each `fileinto` (`Some`) or `discard` (`None`), with the flags it
    /// carried.
    moves: Vec<(Option<String>, BTreeSet<String>)>,
}

impl Run {
    fn flag_set(&self) -> BTreeSet<String> {
        self.flags.iter().cloned().collect()
    }
}

/// The match type, the part, the lists, with `:comparator`'s name dropped.
fn split(args: &[Arg]) -> (String, String, Vec<Vec<String>>) {
    let (mut how, mut part, mut lists) = ("contains".to_string(), "all".to_string(), Vec::new());
    let mut skip = false;
    for a in args {
        match a {
            Arg::Tag(t) if t == "comparator" => skip = true,
            Arg::Tag(t) if ["is", "contains", "matches"].contains(&t.as_str()) => how = t.clone(),
            Arg::Tag(t) => part = t.clone(),
            Arg::List(_) if skip => skip = false,
            Arg::List(l) => lists.push(l.clone()),
        }
    }
    (how, part, lists)
}

fn holds(c: &Cond, msg: Message, run: &Run) -> bool {
    match c {
        Cond::Not(c) => !holds(c, msg, run),
        Cond::All(l) => l.iter().all(|c| holds(c, msg, run)),
        Cond::Any(l) => l.iter().any(|c| holds(c, msg, run)),
        Cond::Const(b) => *b,
        Cond::Prim(name, args) => {
            let (how, part, lists) = split(args);
            match name.as_str() {
                "header" | "address" => {
                    let [names, keys] = &lists[..] else {
                        panic!("{name} {args:?}")
                    };
                    msg.iter()
                        .filter(|(h, _)| names.iter().any(|n| n.eq_ignore_ascii_case(h)))
                        .map(|(_, v)| {
                            if name == "header" {
                                return (*v).to_string();
                            }
                            let addr = v.rsplit_once('<').map_or(*v, |(_, a)| a);
                            let addr = addr.trim_end_matches('>');
                            if part == "domain" {
                                addr.rsplit_once('@').map_or("", |(_, d)| d).to_string()
                            } else {
                                addr.to_string()
                            }
                        })
                        .any(|v| keys.iter().any(|k| compare(&how, &v, k)))
                }
                "hasflag" => lists[0]
                    .iter()
                    .any(|k| run.flags.iter().any(|f| compare(&how, f, k))),
                other => panic!("unknown test {other}"),
            }
        }
    }
}

/// Runs `cmds`; `false` once `stop` ran.
fn exec(cmds: &[Cmd], msg: Message, run: &mut Run) -> bool {
    for cmd in cmds {
        match cmd {
            Cmd::If(arms) => {
                if let Some((_, body)) = arms.iter().find(|(c, _)| holds(c, msg, run)) {
                    if !exec(body, msg, run) {
                        return false;
                    }
                }
            }
            Cmd::Act(name, args) => {
                let words = || -> Vec<String> {
                    args.iter()
                        .flat_map(|a| match a {
                            Arg::List(l) => l.clone(),
                            Arg::Tag(_) => vec![],
                        })
                        .flat_map(|s| {
                            s.split(' ')
                                .filter(|w| !w.is_empty())
                                .map(str::to_string)
                                .collect::<Vec<_>>()
                        })
                        .collect()
                };
                match name.as_str() {
                    "require" | "keep" => {}
                    "stop" => return false,
                    "addflag" => {
                        for w in words() {
                            if !run.flags.iter().any(|f| f.eq_ignore_ascii_case(&w)) {
                                run.flags.push(w);
                            }
                        }
                    }
                    "removeflag" => {
                        let gone = words();
                        run.flags
                            .retain(|f| !gone.iter().any(|g| g.eq_ignore_ascii_case(f)));
                    }
                    "fileinto" => {
                        let set = run.flag_set();
                        run.moves.push((words().into_iter().next(), set));
                    }
                    "discard" => {
                        let set = run.flag_set();
                        run.moves.push((None, set));
                    }
                    other => panic!("unknown command {other}"),
                }
            }
        }
    }
    true
}

/// What the server does with `msg`: the flags the message ends with and
/// where it goes (`None`: stays; `Some("discard")`: deleted).
fn outcome(script: &str, msg: Message) -> (BTreeSet<String>, Option<String>) {
    let mut run = Run {
        flags: Vec::new(),
        moves: Vec::new(),
    };
    exec(&parse(script), msg, &mut run);
    assert!(
        run.moves.len() <= 1,
        "moved twice: {:?}\n{script}",
        run.moves
    );
    match run.moves.pop() {
        Some((to, flags)) => (flags, Some(to.unwrap_or_else(|| "discard".into()))),
        None => (run.flag_set(), None),
    }
}

/// The deepest `{` nesting outside strings and comments.
fn depth(script: &str) -> usize {
    let (mut d, mut most) = (0usize, 0usize);
    for t in lex(script) {
        match t {
            Tok::Sym('{') => {
                d += 1;
                most = most.max(d);
            }
            Tok::Sym('}') => d -= 1,
            _ => {}
        }
    }
    most
}

/// The size bound the layout keeps (#3112): each rule's condition at most
/// twice (its flags and its place in the move chain), plus its folder and
/// at most 200 bytes of commands, on top of 300 bytes for the header and
/// `require`. Linear in the number of rules.
fn linear_bound(rules: &[ScriptRule], ext: &Extensions) -> usize {
    HEADER.len()
        + 300
        + rules
            .iter()
            .map(|r| {
                let folder = match &r.moving {
                    Some(Moving::FileInto(f)) => f.len(),
                    _ => 0,
                };
                2 * condition(r, ext).len() + folder + 200
            })
            .sum::<usize>()
}

// ---- the table -----------------------------------------------------------

fn r(word: &str, flags: &[Flag], to: Option<&str>, stop: bool) -> ScriptRule {
    ScriptRule {
        match_all: true,
        tests: vec![Test {
            field: Field::Subject,
            text: word.into(),
        }],
        flags: flags.to_vec(),
        moving: to.map(|t| {
            if t == "discard" {
                Moving::Discard
            } else {
                Moving::FileInto(t.into())
            }
        }),
        stop,
    }
}

use Flag::{Flagged as F, Seen as S};

struct Row {
    subject: &'static str,
    flags: &'static [&'static str],
    to: Option<&'static str>,
}

const fn row(
    subject: &'static str,
    flags: &'static [&'static str],
    to: Option<&'static str>,
) -> Row {
    Row { subject, flags, to }
}

const SEEN: &str = "\\Seen";
const FLAGGED: &str = "\\Flagged";

fn check(name: &str, script: &str, rows: &[Row], from: &str) {
    assert!(depth(script) <= 2, "{name}: nested too deep\n{script}");
    for row in rows {
        let msg = [("Subject", row.subject), ("From", from)];
        let (flags, to) = outcome(script, &msg);
        let want: BTreeSet<String> = row.flags.iter().map(|f| f.to_string()).collect();
        assert_eq!(
            (flags, to.as_deref()),
            (want, row.to),
            "{name}: subject {:?}\n{script}",
            row.subject
        );
    }
}

#[test]
fn the_script_runs_the_rules_as_the_device_does() {
    let cases: Vec<(&str, Vec<ScriptRule>, Vec<Row>)> = vec![
        (
            "no stop rules",
            vec![
                r("alpha", &[S], None, false),
                r("beta", &[], Some("B"), false),
                r("gamma", &[F], Some("C"), false),
            ],
            vec![
                row("alpha beta gamma", &[SEEN, FLAGGED], Some("B")),
                row("gamma", &[FLAGGED], Some("C")),
                row("other", &[], None),
            ],
        ),
        (
            "a stop rule first (stop only)",
            vec![
                r("halt", &[], None, true),
                r("alpha", &[S], Some("A"), false),
            ],
            vec![
                row("halt alpha", &[], None),
                row("alpha", &[SEEN], Some("A")),
            ],
        ),
        (
            "a stop rule in the middle that only sets flags",
            vec![
                r("alpha", &[S], Some("A"), false),
                r("halt", &[F], None, true),
                r("beta", &[S], Some("B"), false),
            ],
            vec![
                row("alpha halt beta", &[SEEN, FLAGGED], Some("A")),
                row("halt beta", &[FLAGGED], None),
                row("beta", &[SEEN], Some("B")),
            ],
        ),
        (
            "a stop rule last that moves",
            vec![
                r("alpha", &[], Some("A"), false),
                r("beta", &[F], None, false),
                r("halt", &[], Some("H"), true),
            ],
            vec![
                row("beta halt", &[FLAGGED], Some("H")),
                // The earlier move wins; the stop still stops.
                row("alpha halt", &[], Some("A")),
            ],
        ),
        (
            "two stop rules next to each other",
            vec![
                r("alpha", &[F], None, false),
                r("halt", &[], None, true),
                r("quit", &[], Some("Q"), true),
                r("beta", &[S], Some("B"), false),
            ],
            vec![
                row("quit beta", &[], Some("Q")),
                row("alpha halt quit beta", &[FLAGGED], None),
                row("beta", &[SEEN], Some("B")),
                row("alpha beta", &[SEEN, FLAGGED], Some("B")),
            ],
        ),
        (
            "a stop rule whose condition a later rule shares",
            vec![
                r("news", &[], Some("News"), true),
                r("news", &[S], Some("Read"), false),
            ],
            vec![row("news", &[], Some("News")), row("other", &[], None)],
        ),
        (
            "moves and stops after many flags",
            vec![
                r("alpha", &[S], None, false),
                r("beta", &[], Some("discard"), false),
                r("halt", &[F], None, true),
                r("gamma", &[F], Some("G"), false),
                r("quit", &[S], None, true),
                r("delta", &[S, F], Some("D"), false),
            ],
            vec![
                row("alpha beta halt gamma", &[SEEN, FLAGGED], Some("discard")),
                row("gamma quit delta", &[SEEN, FLAGGED], Some("G")),
                row("quit delta", &[SEEN], None),
                row("delta", &[SEEN, FLAGGED], Some("D")),
            ],
        ),
        (
            "only stop rules",
            vec![r("halt", &[S], None, true), r("quit", &[], Some("X"), true)],
            vec![row("quit", &[], Some("X")), row("halt quit", &[SEEN], None)],
        ),
        ("no rules", vec![], vec![row("anything", &[], None)]),
    ];
    for (name, rules, rows) in &cases {
        let script = compile(rules, &ALL).expect(name);
        check(name, &script, rows, "someone@example.org");
        assert!(
            script.len() <= linear_bound(rules, &ALL),
            "{name}: {} bytes",
            script.len()
        );
    }
}

#[test]
fn the_block_list_still_comes_first() {
    let rules = [
        r("alpha", &[S], Some("A"), false),
        r("halt", &[F], None, true),
        r("beta", &[S], Some("B"), false),
    ];
    let blocked = [Blocked::Address("spam@example.org".into())];
    let script = compile_with_blocked(&blocked, "Trash", &rules, &ALL).expect("compiles");
    check(
        "blocked sender",
        &script,
        &[row("alpha halt", &[], Some("Trash"))],
        "Spam <spam@example.org>",
    );
    check(
        "other sender",
        &script,
        &[
            row("alpha halt", &[SEEN, FLAGGED], Some("A")),
            row("halt beta", &[FLAGGED], None),
        ],
        "Ann <ann@example.org>",
    );
}

#[test]
fn a_list_id_stop_rule_stops_the_rest() {
    let rules = [
        ScriptRule {
            match_all: true,
            tests: vec![Test {
                field: Field::ListId,
                text: "news.example.com".into(),
            }],
            flags: vec![S],
            moving: None,
            stop: true,
        },
        r("beta", &[F], Some("B"), false),
    ];
    let script = compile(&rules, &ALL).expect("compiles");
    for (list_id, flags, to) in [
        ("News <news.example.com>", &[SEEN][..], None),
        ("Other <other.example.com>", &[FLAGGED][..], Some("B")),
    ] {
        let msg = [("Subject", "beta"), ("List-Id", list_id)];
        let want: BTreeSet<String> = flags.iter().map(|f| f.to_string()).collect();
        assert_eq!(
            outcome(&script, &msg),
            (want, to.map(str::to_string)),
            "{list_id}"
        );
    }
}

/// Without `imap4flags` (or `fileinto`) the layout writes no command of it.
#[test]
fn missing_extensions_stay_unused() {
    let no_flags = Extensions {
        imap4flags: false,
        ..ALL
    };
    let rules = [
        r("alpha", &[], Some("A"), false),
        r("halt", &[], None, true),
        r("beta", &[], Some("B"), false),
    ];
    let script = compile(&rules, &no_flags).expect("compiles");
    assert!(!script.contains("flag"), "{script}");
    check(
        "no imap4flags",
        &script,
        &[
            row("halt beta", &[], None),
            row("alpha halt", &[], Some("A")),
            row("beta", &[], Some("B")),
        ],
        "a@example.org",
    );

    let no_fileinto = Extensions {
        fileinto: false,
        ..ALL
    };
    let rules = [
        r("halt", &[], None, true),
        r("alpha", &[S], Some("discard"), false),
    ];
    let script = compile(&rules, &no_fileinto).expect("compiles");
    assert!(!script.contains("fileinto"), "{script}");
    check(
        "no fileinto",
        &script,
        &[
            row("halt alpha", &[], None),
            row("alpha", &[SEEN], Some("discard")),
        ],
        "a@example.org",
    );
}

/// #3112: List-Id stop rules ahead of many others. Each stop rule's test
/// is written once, so the size grows with the number of rules, not with
/// stops × later rules.
#[test]
fn list_id_stop_rules_ahead_of_many_others_fit() {
    let stop = |i: usize| ScriptRule {
        match_all: true,
        tests: vec![Test {
            field: Field::ListId,
            text: format!("list{i}.newsletters.example.com"),
        }],
        flags: vec![S],
        moving: None,
        stop: true,
    };
    let later = |i: usize| {
        r(
            &format!("report {i}"),
            &[F],
            Some(&format!("Reports/{i}")),
            false,
        )
    };
    for (stops, others) in [(1, 199), (3, 100), (5, 100), (10, 100), (20, 200)] {
        let rules: Vec<ScriptRule> = (0..stops).map(stop).chain((0..others).map(later)).collect();
        let script = compile(&rules, &ALL).unwrap_or_else(|e| panic!("{stops} + {others}: {e}"));
        let bound = linear_bound(&rules, &ALL);
        assert!(
            script.len() <= bound,
            "{stops} + {others}: {} bytes, bound {bound}",
            script.len()
        );
        if (stops, others) == (5, 100) {
            assert!(script.len() < MAX_SCRIPT / 2, "{} bytes", script.len());
        }
    }
}
