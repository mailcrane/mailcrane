//! Writing Mailcrane's rules as one Sieve script (RFC 5228).
//!
//! The rules keep their local meaning (M4-09):
//!
//! - they run in order; a rule's text tests are "contains", ignoring case
//!   (a List-Id test looks only inside the id's angle brackets, #1366, or
//!   in the whole value when it has none, #1734);
//! - flag actions (mark read, flag) add up;
//! - of the moving actions (move, archive, delete) the first matching rule's
//!   wins;
//! - after a matching rule with "stop processing", later rules don't run.
//!
//! So the script has two parts. First every rule's flags, each guarded by
//! "and no earlier stop-rule matched". Then one `if … elsif …` chain of the
//! moving actions under the same guards, so at most one runs. Flags set
//! with `addflag` (RFC 5232 §5) apply to the message wherever it ends up,
//! including the implicit keep.
//!
//! Every string goes through [`quote`]: `"` and `\` are escaped and CR, LF
//! and NUL are dropped, so nothing in a rule can end a string or add a
//! command.

use std::fmt::Write as _;

/// The extensions a script may use, from the server's `SIEVE` capability.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Extensions {
    /// `fileinto` (RFC 5228 §4.1).
    pub fileinto: bool,
    /// `imap4flags` (RFC 5232).
    pub imap4flags: bool,
    /// `comparator-i;unicode-casemap` (RFC 5051): case-insensitive beyond
    /// ASCII. Without it, matching ignores ASCII case only.
    pub unicode_casemap: bool,
}

impl Extensions {
    /// From the server's list of extensions (any case).
    pub fn from_list<S: AsRef<str>>(list: &[S]) -> Self {
        let has = |name: &str| list.iter().any(|e| e.as_ref().eq_ignore_ascii_case(name));
        Self {
            fileinto: has("fileinto"),
            imap4flags: has("imap4flags"),
            unicode_casemap: has("comparator-i;unicode-casemap"),
        }
    }
}

/// Which header a test looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// The From header (name and address).
    From,
    /// The To and Cc headers.
    ToCc,
    Subject,
    /// The List-Id header (RFC 2919); the text is the id without `<>`.
    ListId,
    /// The From address is exactly the text (normalised: lower case, the
    /// domain as A-labels), never the display name (#3017).
    FromAddress,
    /// The From address's domain is the text or one of its subdomains
    /// (#3017).
    FromDomain,
}

/// One condition: the header contains the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Test {
    pub field: Field,
    pub text: String,
}

/// A flag to add.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    Seen,
    Flagged,
}

/// Where the message goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Moving {
    /// Into this mailbox (its full name, UTF-8).
    FileInto(String),
    /// Deleted for good (local "delete" when there is no Trash).
    Discard,
}

/// One rule, ready for the script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptRule {
    /// All tests must match (`false`: any one).
    pub match_all: bool,
    pub tests: Vec<Test>,
    pub flags: Vec<Flag>,
    pub moving: Option<Moving>,
    pub stop: bool,
}

impl ScriptRule {
    /// The Sieve test this rule compiles to. It can change with the app
    /// (#1366), not only with the rule, so what runs where is decided by
    /// it too.
    pub fn sieve_condition(&self, ext: &Extensions) -> String {
        condition(self, ext)
    }

    /// Whether the server's extensions can express this rule.
    pub fn supported(&self, ext: &Extensions) -> bool {
        let flags_ok = self.flags.is_empty() || ext.imap4flags;
        let moving_ok = match &self.moving {
            None | Some(Moving::Discard) => true,
            Some(Moving::FileInto(_)) => ext.fileinto,
        };
        flags_ok && moving_ok
    }

    /// Whether the rule can ever do anything (local rules without tests or
    /// actions never match).
    fn does_something(&self) -> bool {
        !self.tests.is_empty() && (!self.flags.is_empty() || self.moving.is_some() || self.stop)
    }
}

/// Why no script was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ScriptError {
    /// A rule needs an extension the server doesn't have.
    #[error("unsupported rule")]
    Unsupported,
    /// The script would be larger than [`MAX_SCRIPT`].
    #[error("script too large")]
    TooLarge,
}

/// Largest script we write. Servers commonly allow 1 MiB or less.
pub const MAX_SCRIPT: usize = 256 * 1024;

/// The first line of every script Mailcrane writes.
pub const HEADER: &str =
    "# Written by Mailcrane from its rules. Changes made here are replaced.\r\n";

/// A Sieve quoted string (RFC 5228 §2.4.2): `"` and `\` escaped; CR, LF and
/// NUL dropped (header values are unfolded, and a folder name never has
/// them).
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len().saturating_add(2));
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\r' | '\n' | '\0' => {}
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn test_text(t: &Test, ext: &Extensions) -> String {
    let text = t.text.trim();
    if text.is_empty() {
        // Locally an empty text never matches.
        return "false".into();
    }
    let headers = match t.field {
        Field::From => "\"from\"",
        Field::ToCc => "[\"to\", \"cc\"]",
        Field::Subject => "\"subject\"",
        Field::ListId => "\"list-id\"",
        Field::FromAddress => return address_test(&[text], comparator(ext)),
        Field::FromDomain => return domain_test(&[text], comparator(ext)),
    };
    let comparator = comparator(ext);
    if t.field == Field::ListId {
        return list_id_test(text, comparator);
    }
    // RFC 5228 §5.7; `:contains` has no wildcards, so the text is literal.
    format!("header :contains{comparator} {headers} {}", quote(text))
}

fn comparator(ext: &Extensions) -> &'static str {
    if ext.unicode_casemap {
        " :comparator \"i;unicode-casemap\""
    } else {
        ""
    }
}

/// A Sieve string list (RFC 5228 §2.4.2.1): one string bare, more in
/// brackets.
fn string_list(items: &[String]) -> String {
    match items {
        [one] => one.clone(),
        _ => format!("[{}]", items.join(", ")),
    }
}

/// The From address is exactly one of `addresses`: RFC 5228 §5.1's
/// `address` test with the `:all` part (the default, §2.7.4), so the
/// display name never counts, and `:is` (§2.7.1), so `ann@example.org`
/// never matches `joann@example.org`. The comparator ignores case (the
/// default `i;ascii-casemap`, §2.7.3, or `i;unicode-casemap`, RFC 5051).
fn address_test(addresses: &[&str], comparator: &str) -> String {
    let keys: Vec<String> = addresses
        .iter()
        .map(|a| a.trim())
        .filter(|a| !a.is_empty())
        .map(quote)
        .collect();
    if keys.is_empty() {
        return "false".into();
    }
    format!("address :is{comparator} \"from\" {}", string_list(&keys))
}

/// The From address's domain is one of `domains` or a subdomain of one:
/// the `:domain` part (RFC 5228 §2.7.4) with `:is`, and `:matches "*.d"`
/// (§2.7.1) for the subdomains, so `example.org` never matches
/// `notexample.org`. `*`, `?` and `\` have a meaning in `:matches`; a
/// domain holding one is no domain (the store keeps A-labels only), so it
/// is left out rather than becoming a live wildcard.
fn domain_test(domains: &[&str], comparator: &str) -> String {
    match domain_tests(domains, comparator).as_slice() {
        [] => "false".into(),
        tests => format!("anyof({})", tests.join(", ")),
    }
}

/// [`domain_test`]'s two tests, or none when no domain is usable.
fn domain_tests(domains: &[&str], comparator: &str) -> Vec<String> {
    let domains: Vec<&str> = domains
        .iter()
        .map(|d| d.trim())
        .filter(|d| !d.is_empty() && !d.contains(['*', '?', '\\']))
        .collect();
    if domains.is_empty() {
        return Vec::new();
    }
    let exact: Vec<String> = domains.iter().map(|d| quote(d)).collect();
    let below: Vec<String> = domains.iter().map(|d| quote(&format!("*.{d}"))).collect();
    vec![
        format!(
            "address :domain :is{comparator} \"from\" {}",
            string_list(&exact)
        ),
        format!(
            "address :domain :matches{comparator} \"from\" {}",
            string_list(&below)
        ),
    ]
}

/// A List-Id test (#1366): the text is somewhere inside the id's angle
/// brackets (RFC 2919), as on the device, which stores only the id. Sieve
/// can't pick the last bracket pair, so a description phrase that holds
/// `<…>` itself can still match here, and the server reads every List-Id
/// header: rare gaps the old `:contains "<id>"` had as well. A lone `<` in
/// the phrase widens the first: `List-Id: a<b news <x.example>` matches
/// "news" here but not on the device, since Sieve can't keep `*` from
/// crossing a space or a `<` (#1366 review). `:matches` (RFC 5228 §2.7.1)
/// gives `*`, `?` and `\` a meaning, and an id holds only
/// `[A-Za-z0-9._+=-]` (`list_id_of` in mailcrane-mime): text with any other
/// character can't match on the device either, so it is `false`, never a
/// live wildcard. A List-Id without brackets (`List-Id: deals.shop.example.com`,
/// which RFC 2919 §3 doesn't allow but some senders write) is the id on the
/// device, so the second test matches the text anywhere in a value that is
/// one id as `list_id_of` reads it: no ASCII character outside the id's set
/// (`<`, `@`, `(` and the rest, and a space or a tab inside the value), and
/// a dot (#1734). A bare
/// value with a non-ASCII character (`é`) or longer than 255 characters
/// still matches here and not on the device: Sieve has no character classes
/// or lengths, and such a value is rarer still. The dot test is left out
/// when the text holds one, as a value that contains the text then does
/// too (#1734 review: each test is repeated in later rules' guards).
/// A space or a tab with a character on each side. `list_id_of` trims the
/// value, so whitespace at its edges (a folded `List-Id:` line, a trailing
/// space) leaves the id whole on the device; a server that keeps it must not
/// refuse the value for it (#1734 self-review). Two blanks in a row at an
/// edge are refused here and not on the device: Sieve can't tell a blank
/// from any other character.
const INNER_SPACE: [&str; 2] = ["*? ?*", "*?\t?*"];

fn list_id_test(text: &str, comparator: &str) -> String {
    let id = text.trim_start_matches('<').trim_end_matches('>');
    if id.is_empty() || !id.chars().all(is_list_id_char) {
        return "false".into();
    }
    let header = "\"list-id\"";
    let not_id: Vec<String> = (' '..='~')
        .filter(|c| *c != ' ' && !is_list_id_char(*c))
        .map(|c| quote(&c.to_string()))
        .collect();
    let dot = if id.contains('.') {
        String::new()
    } else {
        format!("header :contains{comparator} {header} \".\", ")
    };
    format!(
        "anyof(header :matches{comparator} {header} {}, \
         allof(not header :contains{comparator} {header} [{}], \
         not header :matches{comparator} {header} [{}], \
         {dot}header :contains{comparator} {header} {}))",
        quote(&format!("*<*{id}*>*")),
        not_id.join(", "),
        INNER_SPACE.map(quote).join(", "),
        quote(id)
    )
}

/// A character `list_id_of` (mailcrane-mime) keeps in an id.
fn is_list_id_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+' | '=')
}

fn condition(rule: &ScriptRule, ext: &Extensions) -> String {
    let tests: Vec<String> = rule.tests.iter().map(|t| test_text(t, ext)).collect();
    match tests.as_slice() {
        [one] => one.clone(),
        _ if rule.match_all => format!("allof({})", tests.join(", ")),
        _ => format!("anyof({})", tests.join(", ")),
    }
}

/// One entry of the block list (#3017), normalised by the caller: lower
/// case, a domain as A-labels (a caller may add its Unicode form as a
/// second entry, for a server that compares the header as it came).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Blocked {
    /// Exactly this From address.
    Address(String),
    /// From this domain or one of its subdomains.
    Domain(String),
}

/// The flag a matching stop rule adds to the script's own flag variable
/// (RFC 5232 §3), so later rules add none; removed before any move, so it
/// never reaches a message. `$` keywords are free for clients (RFC 3501
/// §2.3.2).
const STOP_MARK: &str = "$MailcraneStop";

/// Most block-list entries in one `if` of the script.
pub const BLOCK_GROUP: usize = 50;

/// The script for `rules`, in order. Fails if any rule is unsupported (the
/// caller keeps those on the device) or the script is too large.
pub fn compile(rules: &[ScriptRule], ext: &Extensions) -> Result<String, ScriptError> {
    compile_with_blocked(&[], "", rules, ext)
}

/// [`compile`], with the block list first (#3017): in groups of at most
/// [`BLOCK_GROUP`] entries, a blocked sender's message is filed into
/// `trash` (RFC 5228 §4.1) and the script stops there (§3.3), so no rule
/// of the user's runs for it. Needs `fileinto`; an empty `blocked` gives
/// exactly [`compile`]'s script.
pub fn compile_with_blocked(
    blocked: &[Blocked],
    trash: &str,
    rules: &[ScriptRule],
    ext: &Extensions,
) -> Result<String, ScriptError> {
    if rules.iter().any(|r| !r.supported(ext)) || (!blocked.is_empty() && !ext.fileinto) {
        return Err(ScriptError::Unsupported);
    }
    let rules: Vec<&ScriptRule> = rules.iter().filter(|r| r.does_something()).collect();
    let conds: Vec<String> = rules.iter().map(|r| condition(r, ext)).collect();
    // Whether a later rule adds flags or moves: only then does a stop rule
    // need a place in the flags part or the move chain.
    let flags_after: Vec<bool> = (0..rules.len())
        .map(|i| rules[i + 1..].iter().any(|r| !r.flags.is_empty()))
        .collect();
    let moves_after: Vec<bool> = (0..rules.len())
        .map(|i| rules[i + 1..].iter().any(|r| r.moving.is_some()))
        .collect();
    let marks: Vec<bool> = rules
        .iter()
        .zip(&flags_after)
        .map(|(r, after)| r.stop && *after)
        .collect();
    let uses_flags = rules.iter().any(|r| !r.flags.is_empty());
    let uses_fileinto = rules
        .iter()
        .any(|r| matches!(r.moving, Some(Moving::FileInto(_))));
    let mut require = Vec::new();
    if uses_fileinto || !blocked.is_empty() {
        require.push("\"fileinto\"");
    }
    if uses_flags {
        require.push("\"imap4flags\"");
    }
    if ext.unicode_casemap
        && (!blocked.is_empty()
            || rules
                .iter()
                .any(|r| r.tests.iter().any(|t| !t.text.trim().is_empty())))
    {
        require.push("\"comparator-i;unicode-casemap\"");
    }

    let mut out = String::from(HEADER);
    if !require.is_empty() {
        let _ = write!(out, "require [{}];\r\n", require.join(", "));
    }
    let comparator = comparator(ext);
    for group in blocked.chunks(BLOCK_GROUP) {
        let mut addresses = Vec::new();
        let mut domains = Vec::new();
        for entry in group {
            match entry {
                Blocked::Address(a) => addresses.push(a.as_str()),
                Blocked::Domain(d) => domains.push(d.as_str()),
            }
        }
        let mut tests = Vec::new();
        if !addresses.is_empty() {
            tests.push(address_test(&addresses, comparator));
        }
        tests.extend(domain_tests(&domains, comparator));
        let cond = match tests.as_slice() {
            [] => continue,
            [one] => one.clone(),
            many => format!("anyof({})", many.join(", ")),
        };
        let _ = write!(
            out,
            "if {cond} {{\r\n  fileinto {};\r\n  stop;\r\n}}\r\n",
            quote(trash)
        );
        if out.len() > MAX_SCRIPT {
            return Err(ScriptError::TooLarge);
        }
    }
    // The flags part (RFC 5232 §4: `fileinto` and the implicit keep take
    // the flags set so far, so every flag comes before every move). A stop
    // rule that matched adds STOP_MARK, and the flags of every later rule
    // wait for its absence (`hasflag`, §5), so each stop rule's condition
    // is written once (#3112), not in the guard of every later rule.
    let mut marked = false;
    for (i, (rule, cond)) in rules.iter().zip(&conds).enumerate() {
        let mut flags: Vec<&str> = Vec::new();
        for f in &rule.flags {
            let name = match f {
                Flag::Seen => "\"\\\\Seen\"",
                Flag::Flagged => "\"\\\\Flagged\"",
            };
            if !flags.contains(&name) {
                flags.push(name);
            }
        }
        let mark = quote(STOP_MARK);
        if marks[i] {
            flags.push(&mark);
        }
        if !flags.is_empty() {
            let guard = if marked {
                format!("allof({cond}, not hasflag {mark})")
            } else {
                cond.clone()
            };
            let _ = write!(
                out,
                "if {guard} {{\r\n  addflag [{}];\r\n}}\r\n",
                flags.join(", ")
            );
        }
        marked |= marks[i];
        if out.len() > MAX_SCRIPT {
            return Err(ScriptError::TooLarge);
        }
    }
    if marked {
        let _ = write!(out, "removeflag {};\r\n", quote(STOP_MARK));
    }
    // The move chain: the first match wins. A stop rule without a move
    // takes its place in it as `stop;`, so no move of a later rule runs
    // once it matched (RFC 5228 §3.3), while a move of an earlier rule
    // still comes first.
    let mut first = true;
    for (i, (rule, cond)) in rules.iter().zip(&conds).enumerate() {
        let action = match &rule.moving {
            Some(Moving::FileInto(mailbox)) => format!("fileinto {};", quote(mailbox)),
            Some(Moving::Discard) => "discard;".into(),
            None if rule.stop && moves_after[i] => "stop;".into(),
            None => continue,
        };
        let keyword = if first { "if" } else { "elsif" };
        let _ = write!(out, "{keyword} {cond} {{\r\n  {action}\r\n}}\r\n");
        first = false;
        if out.len() > MAX_SCRIPT {
            return Err(ScriptError::TooLarge);
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "script_eval_tests.rs"]
mod eval_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const ALL: Extensions = Extensions {
        fileinto: true,
        imap4flags: true,
        unicode_casemap: false,
    };

    fn rule(tests: Vec<Test>, flags: Vec<Flag>, moving: Option<Moving>, stop: bool) -> ScriptRule {
        ScriptRule {
            match_all: true,
            tests,
            flags,
            moving,
            stop,
        }
    }

    fn subject(t: &str) -> Test {
        Test {
            field: Field::Subject,
            text: t.into(),
        }
    }

    #[test]
    fn extensions_come_from_the_capability() {
        let ext = Extensions::from_list(&["FileInto", "vacation", "comparator-i;unicode-casemap"]);
        assert!(ext.fileinto && !ext.imap4flags && ext.unicode_casemap);
    }

    #[test]
    fn one_rule_of_each_kind() {
        let rules = [
            rule(
                vec![Test {
                    field: Field::From,
                    text: "boss@example.org".into(),
                }],
                vec![Flag::Flagged],
                None,
                false,
            ),
            ScriptRule {
                match_all: false,
                tests: vec![
                    subject("Invoice"),
                    Test {
                        field: Field::ToCc,
                        text: "billing".into(),
                    },
                ],
                flags: vec![Flag::Seen, Flag::Seen],
                moving: Some(Moving::FileInto("Bills".into())),
                stop: false,
            },
            rule(
                vec![Test {
                    field: Field::ListId,
                    text: "<news.example.net>".into(),
                }],
                vec![],
                Some(Moving::Discard),
                false,
            ),
        ];
        let script = compile(&rules, &ALL).expect("compiles");
        let want = format!(
            "{HEADER}require [\"fileinto\", \"imap4flags\"];\r\n\
             if header :contains \"from\" \"boss@example.org\" {{\r\n  addflag [\"\\\\Flagged\"];\r\n}}\r\n\
             if anyof(header :contains \"subject\" \"Invoice\", header :contains [\"to\", \"cc\"] \"billing\") {{\r\n  addflag [\"\\\\Seen\"];\r\n}}\r\n\
             if anyof(header :contains \"subject\" \"Invoice\", header :contains [\"to\", \"cc\"] \"billing\") {{\r\n  fileinto \"Bills\";\r\n}}\r\n\
             elsif {} {{\r\n  discard;\r\n}}\r\n",
            list_id_want("", "news.example.net")
        );
        assert_eq!(script, want);
    }

    #[test]
    fn stop_processing_guards_later_rules() {
        let rules = [
            rule(vec![subject("a")], vec![Flag::Seen], None, true),
            rule(
                vec![subject("b")],
                vec![],
                Some(Moving::FileInto("B".into())),
                true,
            ),
            rule(
                vec![subject("c")],
                vec![],
                Some(Moving::FileInto("C".into())),
                false,
            ),
        ];
        let script = compile(&rules, &ALL).expect("compiles");
        // #3112: each condition once; a stop rule marks the run instead of
        // guarding every later rule, and holds a place in the move chain.
        let want = format!(
            "{HEADER}require [\"fileinto\", \"imap4flags\"];\r\n\
             if header :contains \"subject\" \"a\" {{\r\n  addflag [\"\\\\Seen\"];\r\n}}\r\n\
             if header :contains \"subject\" \"a\" {{\r\n  stop;\r\n}}\r\n\
             elsif header :contains \"subject\" \"b\" {{\r\n  fileinto \"B\";\r\n}}\r\n\
             elsif header :contains \"subject\" \"c\" {{\r\n  fileinto \"C\";\r\n}}\r\n"
        );
        assert_eq!(script, want);
    }

    #[test]
    fn quotes_backslashes_and_non_ascii_are_escaped() {
        assert_eq!(quote(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(quote("Ünïcödé/Ordner 📁"), "\"Ünïcödé/Ordner 📁\"");
        assert_eq!(quote("x\"; discard;\r\n#"), "\"x\\\"; discard;#\"");
        let rules = [rule(
            vec![subject(r#"say "hi" \o/"#)],
            vec![],
            Some(Moving::FileInto("Été/\"Quoted\" \\ box".into())),
            false,
        )];
        let script = compile(&rules, &ALL).expect("compiles");
        assert!(script.contains(r#"header :contains "subject" "say \"hi\" \\o/""#));
        assert!(script.contains(r#"fileinto "Été/\"Quoted\" \\ box";"#));
    }

    #[test]
    fn unicode_casemap_is_used_when_offered() {
        let ext = Extensions {
            unicode_casemap: true,
            ..ALL
        };
        let script = compile(
            &[rule(vec![subject("ä")], vec![Flag::Seen], None, false)],
            &ext,
        )
        .expect("compiles");
        assert!(script.contains("\"comparator-i;unicode-casemap\"]"));
        assert!(
            script.contains("header :contains :comparator \"i;unicode-casemap\" \"subject\" \"ä\"")
        );
    }

    #[test]
    fn missing_extensions_are_reported() {
        let none = Extensions::default();
        let move_rule = rule(
            vec![subject("x")],
            vec![],
            Some(Moving::FileInto("X".into())),
            false,
        );
        let flag_rule = rule(vec![subject("x")], vec![Flag::Seen], None, false);
        let discard_rule = rule(vec![subject("x")], vec![], Some(Moving::Discard), false);
        assert!(!move_rule.supported(&none) && !flag_rule.supported(&none));
        assert!(discard_rule.supported(&none));
        assert_eq!(compile(&[move_rule], &none), Err(ScriptError::Unsupported));
        let script = compile(&[discard_rule], &none).expect("core Sieve only");
        assert!(!script.contains("require"));
    }

    #[test]
    fn empty_rules_and_texts_never_match() {
        let script = compile(&[rule(vec![], vec![Flag::Seen], None, false)], &ALL).expect("ok");
        assert_eq!(script, HEADER);
        let script = compile(
            &[rule(vec![subject("  ")], vec![Flag::Seen], None, false)],
            &ALL,
        )
        .expect("ok");
        assert!(script.contains("if false {"));
    }

    fn list_id(text: &str) -> Test {
        Test {
            field: Field::ListId,
            text: text.into(),
        }
    }

    /// What a List-Id test for `id` compiles to, with `c` the comparator part.
    fn list_id_want(c: &str, id: &str) -> String {
        // Every printable ASCII character `list_id_of` refuses but a space,
        // then a space or a tab inside the value.
        let not_id = concat!(
            r##"["!", "\"", "#", "$", "%", "&", "'", "(", ")", "*", ",", "/", ":", ";", "<", ">", "?", "@", "##,
            r##""[", "\\", "]", "^", "`", "{", "|", "}", "~"]"##,
        );
        // No dot test when the id holds a dot (#1734 review).
        let dot = if id.contains('.') {
            String::new()
        } else {
            format!("header :contains{c} \"list-id\" \".\", ")
        };
        format!(
            "anyof(header :matches{c} \"list-id\" \"*<*{id}*>*\", \
             allof(not header :contains{c} \"list-id\" {not_id}, \
             not header :matches{c} \"list-id\" [\"*? ?*\", \"*?\t?*\"], \
             {dot}header :contains{c} \"list-id\" \"{id}\"))"
        )
    }

    /// #1366: a List-Id test is "contains" inside the brackets, written
    /// from RFC 5228 §2.7.1; the id is the text without `<>` or spaces.
    #[test]
    fn a_list_id_test_matches_inside_the_brackets() {
        let none = Extensions::default();
        for (text, id) in [
            ("qalist", "qalist"),
            ("<news.example.net>", "news.example.net"),
            (" a-b_c+d=e.NET ", "a-b_c+d=e.NET"),
        ] {
            assert_eq!(
                test_text(&list_id(text), &none),
                list_id_want("", id),
                "{text:?}"
            );
        }
        let casemap = Extensions {
            unicode_casemap: true,
            ..ALL
        };
        assert_eq!(
            test_text(&list_id("qalist"), &casemap),
            list_id_want(" :comparator \"i;unicode-casemap\"", "qalist")
        );
    }

    /// #1734: a List-Id written without brackets (`List-Id: deals.shop.example.com`,
    /// which RFC 2919 §3 doesn't allow) is the id on the device (`list_id_of`), so
    /// on the server too the text may be anywhere in a value that is one bare id.
    #[test]
    fn a_list_id_test_also_matches_a_value_without_brackets() {
        let bare = list_id_want;
        let none = Extensions::default();
        assert_eq!(
            test_text(&list_id("shop.example"), &none),
            bare("", "shop.example")
        );
        let casemap = Extensions {
            unicode_casemap: true,
            ..ALL
        };
        assert_eq!(
            test_text(&list_id("<news.example.net>"), &casemap),
            bare(" :comparator \"i;unicode-casemap\"", "news.example.net")
        );
        // #1734 review: a value `list_id_of` refuses (`news@shop.example.com`,
        // `shop.example.com(Deals)`, a tab) holds one of the ruled-out
        // characters, so the bare branch is false for it, as on the device.
        let text = test_text(&list_id("shop.example"), &none);
        let not_id = text
            .split("not header :contains \"list-id\" [")
            .nth(1)
            .and_then(|rest| rest.split(']').next())
            .expect("a key list");
        for c in ["@", "(", ")", ";", ",", ":", "/", "<", ">"] {
            assert!(not_id.contains(&quote(c)), "{c:?} not ruled out");
        }
        // #1734 self-review: whitespace only inside the value, as the device
        // trims it (`List-Id:\r\n\tdeals.shop.example`, a trailing space).
        assert!(!not_id.contains("\" \""), "a space at an edge ruled out");
        assert!(text.contains("not header :matches \"list-id\" [\"*? ?*\", \"*?\t?*\"]"));
        for c in ['.', '-', '_', '+', '=', 'a', '0'] {
            assert!(!not_id.contains(&quote(&c.to_string())), "{c:?} ruled out");
        }
    }

    /// #1366: text no id can hold is `false`, never a wildcard.
    #[test]
    fn a_list_id_test_with_other_characters_never_matches() {
        for text in [
            "a*b",
            "a?b",
            "a\\b",
            "a\"b",
            "a b",
            "é.example",
            "<>",
            "<",
            "  ",
        ] {
            assert_eq!(test_text(&list_id(text), &ALL), "false", "{text:?}");
        }
    }

    #[test]
    fn huge_scripts_are_refused() {
        let big = "x".repeat(MAX_SCRIPT);
        let rules = [rule(vec![subject(&big)], vec![Flag::Seen], None, false)];
        assert_eq!(compile(&rules, &ALL), Err(ScriptError::TooLarge));
    }

    fn from_address(t: &str) -> Test {
        Test {
            field: Field::FromAddress,
            text: t.into(),
        }
    }

    fn from_domain(t: &str) -> Test {
        Test {
            field: Field::FromDomain,
            text: t.into(),
        }
    }

    /// #3017: an exact address and a domain with its subdomains, never
    /// "contains" and never the display name (RFC 5228 §2.7.4, §5.1).
    #[test]
    fn exact_from_tests_use_the_address_test() {
        assert_eq!(
            test_text(&from_address("ann@example.org"), &ALL),
            "address :is \"from\" \"ann@example.org\""
        );
        assert_eq!(
            test_text(&from_domain("example.org"), &ALL),
            "anyof(address :domain :is \"from\" \"example.org\", \
             address :domain :matches \"from\" \"*.example.org\")"
        );
        let casemap = Extensions {
            unicode_casemap: true,
            ..ALL
        };
        assert_eq!(
            test_text(&from_address("ann@example.org"), &casemap),
            "address :is :comparator \"i;unicode-casemap\" \"from\" \"ann@example.org\""
        );
        // Quotes, backslashes and line breaks can't end the string.
        assert_eq!(
            test_text(&from_address("a\"b\\c\r\n@x.example"), &ALL),
            "address :is \"from\" \"a\\\"b\\\\c@x.example\""
        );
        // A wildcard never goes live in `:matches`; empty never matches.
        assert_eq!(test_text(&from_domain("*.example"), &ALL), "false");
        assert_eq!(test_text(&from_domain("a?b"), &ALL), "false");
        assert_eq!(test_text(&from_address("  "), &ALL), "false");
    }

    /// #3017: the block list comes first, in groups, each filing into the
    /// Trash and stopping; the user's rules follow unchanged. Compared with
    /// a hand-written script.
    #[test]
    fn the_block_list_comes_first_and_stops() {
        let blocked = [
            Blocked::Address("ann@example.org".into()),
            Blocked::Domain("spam.example".into()),
            Blocked::Domain("xn--bcher-kva.example".into()),
            Blocked::Domain("bücher.example".into()),
        ];
        let rules = [rule(
            vec![subject("Invoice")],
            vec![Flag::Seen],
            Some(Moving::FileInto("Bills".into())),
            false,
        )];
        let script =
            compile_with_blocked(&blocked, "Deleted \"Items\"", &rules, &ALL).expect("compiles");
        let want = format!(
            "{HEADER}require [\"fileinto\", \"imap4flags\"];\r\n\
             if anyof(address :is \"from\" \"ann@example.org\", \
             address :domain :is \"from\" [\"spam.example\", \"xn--bcher-kva.example\", \"bücher.example\"], \
             address :domain :matches \"from\" [\"*.spam.example\", \"*.xn--bcher-kva.example\", \"*.bücher.example\"]) {{\r\n  \
             fileinto \"Deleted \\\"Items\\\"\";\r\n  stop;\r\n}}\r\n\
             if header :contains \"subject\" \"Invoice\" {{\r\n  addflag [\"\\\\Seen\"];\r\n}}\r\n\
             if header :contains \"subject\" \"Invoice\" {{\r\n  fileinto \"Bills\";\r\n}}\r\n"
        );
        assert_eq!(script, want);

        // No block list: exactly the old script.
        assert_eq!(
            compile_with_blocked(&[], "Trash", &rules, &ALL),
            compile(&rules, &ALL)
        );
        // Only addresses, with the Unicode comparator.
        let casemap = Extensions {
            unicode_casemap: true,
            ..ALL
        };
        let script = compile_with_blocked(
            &[Blocked::Address("ann@example.org".into())],
            "Trash",
            &[],
            &casemap,
        )
        .expect("compiles");
        assert_eq!(
            script,
            format!(
                "{HEADER}require [\"fileinto\", \"comparator-i;unicode-casemap\"];\r\n\
                 if address :is :comparator \"i;unicode-casemap\" \"from\" \"ann@example.org\" {{\r\n  \
                 fileinto \"Trash\";\r\n  stop;\r\n}}\r\n"
            )
        );
        // The block list needs fileinto.
        let no_fileinto = Extensions {
            fileinto: false,
            ..ALL
        };
        assert_eq!(
            compile_with_blocked(&blocked, "Trash", &[], &no_fileinto),
            Err(ScriptError::Unsupported)
        );
    }

    #[test]
    fn the_block_list_is_grouped_and_two_thousand_entries_fit() {
        let blocked: Vec<Blocked> = (0..2_000)
            .map(|i| {
                if i % 2 == 0 {
                    Blocked::Address(format!("sender-number-{i}@some-long-domain-name.example"))
                } else {
                    Blocked::Domain(format!("blocked-domain-number-{i}.example"))
                }
            })
            .collect();
        let casemap = Extensions {
            unicode_casemap: true,
            ..ALL
        };
        let script = compile_with_blocked(&blocked, "Trash", &[], &casemap).expect("fits");
        assert!(script.len() <= MAX_SCRIPT);
        assert_eq!(script.matches("stop;").count(), 2_000 / BLOCK_GROUP);
        assert_eq!(script.matches("fileinto \"Trash\";").count(), 40);
    }

    proptest! {
        /// Whatever the text, the quoted string ends exactly at its last
        /// character: no unescaped quote inside, no line break.
        #[test]
        fn quoted_strings_stay_one_string(s in "\\PC{0,80}|[\"\\\\\r\n ;{}]{0,20}") {
            let q = quote(&s);
            prop_assert!(q.starts_with('"') && q.ends_with('"') && q.len() >= 2);
            let inner = &q[1..q.len() - 1];
            prop_assert!(!inner.contains('\r') && !inner.contains('\n'));
            let mut escaped = false;
            for c in inner.chars() {
                if escaped { escaped = false; continue; }
                if c == '\\' { escaped = true; continue; }
                prop_assert!(c != '"');
            }
            prop_assert!(!escaped);
        }
    }
}
