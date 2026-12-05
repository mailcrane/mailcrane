//! The Public Suffix List, vendored as data (#1263).
//!
//! `data/public_suffix_list.dat` holds the list (MPL-2.0), ICANN and private
//! sections both: the licence header, `VERSION`/`COMMIT`, the section
//! markers and every rule verbatim. Its other comments are dropped, because
//! they name contributors and their addresses (AGENTS.md 4.1; a note in the
//! file's header says so). It is refreshed by hand with
//! `scripts/fleet/psl-refresh.ps1`. Nothing is fetched at run time (ADR
//! 0006). [`public_suffix_len`] follows the "Formal algorithm" on
//! <https://publicsuffix.org/list/>: an exception rule wins, then the
//! longest matching rule, and `*` when nothing matches.
//!
//! `auth::org_domain` and `auth::is_public_suffix` read it, and so does
//! `mailcrane-jmap`'s credentials gate (`http::sends_credentials`, #1678),
//! which includes this file by `#[path]` as it does `org.rs`.
//! `org::known_registrable_domain` keeps its own hand lists (#1263 spec),
//! and the jmap gate reads both. Since #1651 `mailcrane-core`'s autoconfig
//! and Sieve SRV trust gates read the list through those two functions too,
//! so a refresh changes which hosts may receive a password: review it as a
//! security change.

use std::collections::HashSet;
use std::sync::OnceLock;

const LIST: &str = include_str!("../data/public_suffix_list.dat");

/// The parsed rules: each set holds a rule's labels joined by dots,
/// lowercase, with non-ASCII rules in both their Unicode and their A-label
/// form.
#[derive(Default)]
struct Rules {
    /// Plain rules: `github.io`.
    plain: HashSet<String>,
    /// Wildcard rules, without their `*.`: `ck` for `*.ck`.
    wild: HashSet<String>,
    /// Exception rules, without their `!`: `www.ck` for `!www.ck`.
    except: HashSet<String>,
    /// The most labels a lookup ever has to look at: the longest rule, one
    /// more for a wildcard.
    depth: usize,
}

fn rules() -> &'static Rules {
    static RULES: OnceLock<Rules> = OnceLock::new();
    RULES.get_or_init(|| parse(LIST))
}

/// Builds the rule sets from the list's text: one rule per line, read up
/// to the first whitespace, skipping blank lines and `//` comments.
fn parse(text: &str) -> Rules {
    let mut r = Rules::default();
    for line in text.lines() {
        let Some(rule) = line.split_whitespace().next() else {
            continue;
        };
        if rule.starts_with("//") {
            continue;
        }
        let (set, name, extra) = if let Some(rest) = rule.strip_prefix("*.") {
            (&mut r.wild, rest, 1)
        } else if let Some(rest) = rule.strip_prefix('!') {
            (&mut r.except, rest, 0)
        } else {
            (&mut r.plain, rule, 0)
        };
        let name = name.to_lowercase();
        if name.is_empty() || name.split('.').any(str::is_empty) {
            continue;
        }
        let labels = name.split('.').count();
        r.depth = r.depth.max(labels.saturating_add(extra));
        if !name.is_ascii() {
            if let Ok(ascii) = idna::domain_to_ascii(&name) {
                if ascii.split('.').count() == labels {
                    set.insert(ascii);
                }
            }
        }
        set.insert(name);
    }
    r
}

/// The number of labels in the public suffix of `domain` (lowercase, no
/// trailing dot): the longest matching rule of the list, or the label of
/// the exception rule's parent, or 1 by the default `*` rule. Equal to the
/// label count when `domain` is itself a public suffix (`github.io`).
/// `None` for an empty domain or one with an empty label (`a..b`, `.b`).
///
/// Linear in the length of `domain`: only the last few labels are looked
/// up, as many as the longest rule has.
pub(crate) fn public_suffix_len(domain: &str) -> Option<usize> {
    if domain.is_empty() || domain.split('.').any(str::is_empty) {
        return None;
    }
    let r = rules();
    // The byte offsets where the last `depth` suffixes start, shortest
    // first: `io`, `github.io`, `alice.github.io`.
    let mut starts = Vec::with_capacity(r.depth);
    let mut end = domain.len();
    while starts.len() < r.depth {
        match domain.get(..end).and_then(|s| s.rfind('.')) {
            Some(dot) => {
                starts.push(dot.saturating_add(1));
                end = dot;
            }
            None => {
                starts.push(0);
                break;
            }
        }
    }
    let suffix = |labels: usize| -> Option<&str> {
        let start = *starts.get(labels.checked_sub(1)?)?;
        domain.get(start..)
    };
    let mut best = 1;
    let mut exception = None;
    for k in 1..=starts.len() {
        let Some(s) = suffix(k) else {
            break;
        };
        if r.except.contains(s) {
            exception = Some(k.saturating_sub(1));
        }
        if r.plain.contains(s) {
            best = best.max(k);
        }
        // `*.ck` matches any one label above `ck`.
        if k >= 2 && suffix(k.saturating_sub(1)).is_some_and(|p| r.wild.contains(p)) {
            best = best.max(k);
        }
    }
    Some(exception.unwrap_or(best))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The registrable domain as `test_psl.txt` defines it: the public
    /// suffix plus one label, `None` for a suffix or an invalid name.
    fn registrable(input: &str) -> Option<String> {
        let lower = input.to_lowercase();
        let ascii = if lower.is_ascii() {
            lower.clone()
        } else {
            idna::domain_to_ascii(&lower).ok()?
        };
        let n = public_suffix_len(&ascii)?;
        let labels: Vec<&str> = lower.split('.').collect();
        if n >= labels.len() || ascii.split('.').count() != labels.len() {
            return None;
        }
        // The Unicode form of a non-ASCII rule is in the set too.
        if !lower.is_ascii() {
            assert_eq!(public_suffix_len(&lower), Some(n), "{input}");
        }
        Some(labels.get(labels.len().saturating_sub(n + 1)..)?.join("."))
    }

    /// Reads one argument of a `checkPublicSuffix` line: `null` or a quoted
    /// string.
    fn arg(s: &str) -> Option<String> {
        let s = s.trim();
        if s == "null" {
            return None;
        }
        Some(s.trim_matches('\'').to_owned())
    }

    /// Every case of the list project's own test file, read from the
    /// vendored copy at test time.
    #[test]
    fn the_list_projects_own_tests_pass() {
        let cases = include_str!("../data/test_psl.txt");
        let mut ran = 0;
        for line in cases.lines().map(str::trim) {
            let Some(call) = line
                .strip_prefix("checkPublicSuffix(")
                .and_then(|l| l.strip_suffix(");"))
            else {
                continue;
            };
            let Some((input, expected)) = call.split_once(',') else {
                panic!("unreadable line: {line}");
            };
            let got = arg(input).and_then(|i| registrable(&i));
            assert_eq!(got, arg(expected), "{line}");
            ran += 1;
        }
        assert!(ran >= 70, "only {ran} cases");
    }

    #[test]
    fn the_vendored_list_is_not_older_than_2026_12_02() {
        let version = LIST
            .lines()
            .find_map(|l| l.strip_prefix("// VERSION: "))
            .unwrap_or_default();
        assert!(version.len() >= 10, "{version}");
        assert!(version >= "2026-12-02", "{version}");
        assert!(LIST.contains("// ===BEGIN PRIVATE DOMAINS==="));
    }

    /// A loose bound, for a debug build sharing the machine with the rest
    /// of the suite: it catches a quadratic parse, not a slow machine.
    #[test]
    fn building_the_rules_is_fast() {
        let start = std::time::Instant::now();
        let r = parse(LIST);
        let took = start.elapsed();
        assert!(r.plain.len() > 5_000, "{}", r.plain.len());
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    }

    #[test]
    fn rules_and_tricky_names() {
        let len = public_suffix_len;
        // Private suffixes under TLDs the hand lists don't know.
        assert_eq!(len("alice.github.io"), Some(2));
        assert_eq!(len("github.io"), Some(2));
        assert_eq!(len("www.alice.synology.me"), Some(2));
        assert_eq!(len("alice.pythonanywhere.com"), Some(2));
        // Wildcards and exceptions.
        assert_eq!(len("www.ck"), Some(1));
        assert_eq!(len("a.b.ck"), Some(2));
        assert_eq!(len("b.ck"), Some(2));
        assert_eq!(len("a.b.kawasaki.jp"), Some(3));
        assert_eq!(len("city.kawasaki.jp"), Some(2));
        assert_eq!(len("www.city.kawasaki.jp"), Some(2));
        // IDN: the rule `公司.cn`, by A-label and by Unicode.
        assert_eq!(len("xn--55qx5d.cn"), Some(2));
        assert_eq!(len("a.xn--55qx5d.cn"), Some(2));
        assert_eq!(len("a.公司.cn"), Some(2));
        // Unlisted TLDs fall to `*`.
        assert_eq!(len("a.b.example"), Some(1));
        assert_eq!(len("co.uk"), Some(2));
        assert_eq!(len("a.b.c.d.e.co.uk"), Some(2));
        // Invalid names.
        for bad in ["", ".", "a..github.io", ".github.io", "github.io."] {
            assert_eq!(len(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn comments_markers_and_trailing_whitespace_in_the_data() {
        let r = parse(
            "// a comment\n\n// ===BEGIN PRIVATE DOMAINS===\nexample.zz \t trailing\n*.wild.zz\n!x.wild.zz\n  \n",
        );
        assert!(r.plain.contains("example.zz"));
        assert!(r.wild.contains("wild.zz"));
        assert!(r.except.contains("x.wild.zz"));
        assert_eq!(r.plain.len(), 1);
        assert_eq!(r.depth, 3);
    }

    /// 10,000 labels: no quadratic work, and an answer.
    #[test]
    fn a_very_long_host_is_quick() {
        let host = format!("{}github.io", "a.".repeat(10_000));
        // Build the rules first, so only the lookup is timed.
        assert_eq!(public_suffix_len("github.io"), Some(2));
        let start = std::time::Instant::now();
        for _ in 0..100 {
            assert_eq!(public_suffix_len(&host), Some(2));
        }
        // A quadratic walk would take minutes; a linear one, milliseconds.
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }
}
