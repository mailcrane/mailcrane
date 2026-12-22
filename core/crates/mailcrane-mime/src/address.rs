//! Parsing the recipient lists people type: `Name <a@b>`, bare `a@b`,
//! `"Quoted, Name" <a@b>`, separated by commas or semicolons.
//!
//! This is deliberately stricter than RFC 5322 §3.4: it accepts what a
//! person types into a To field and what an SMTP server will take, and
//! reports everything else per entry so the apps can mark it. Groups,
//! comments, quoted local parts and domain literals are not accepted.

use crate::model::Address;

/// Longest input accepted by [`parse_address_list`], in bytes.
pub const MAX_LIST_BYTES: usize = 64 * 1024;

/// Most entries in one list.
pub const MAX_ENTRIES: usize = 500;

/// Longest address (RFC 5321 §4.5.3.1.3 path minus the angle brackets).
const MAX_ADDRESS: usize = 254;
/// The local part may be as long as the address allows (#1057). RFC 5321
/// §4.5.3.1.1's 64 is the least a server must accept, and §4.5.3.1 asks
/// implementations to avoid limits where they can: bulk mail uses longer
/// VERP-style local parts, and SMTP's own check (`mailcrane-smtp`) only
/// limits the whole address, so a lower limit here only turned real
/// addresses red.
const MAX_LOCAL: usize = MAX_ADDRESS;
/// RFC 1035 §2.3.4.
const MAX_LABEL: usize = 63;
/// Longest display name kept, in chars.
const MAX_NAME_CHARS: usize = 256;
/// Longest entry text kept in an [`InvalidAddress`], in chars.
const MAX_ECHO_CHARS: usize = 320;

/// What is wrong with one entry of a recipient list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddressProblem {
    /// There is no `@`, or more than one outside quotes.
    MissingAt,
    /// The part before `@` is empty or has characters an address can't have.
    InvalidLocalPart,
    /// The part after `@` is not a valid domain name.
    InvalidDomain,
    /// A line break or other control character. Rejected rather than
    /// stripped, because it could start a new header line.
    ControlCharacter,
    /// The address has characters outside ASCII. Sending to those needs
    /// SMTPUTF8 (RFC 6531), which isn't supported yet.
    NonAscii,
    /// A quote or `<` is never closed, or there is text after `>`.
    Malformed,
    /// The address, or the whole list, is too long.
    TooLong,
    /// The list has more than [`MAX_ENTRIES`] entries.
    TooMany,
}

/// One entry of a list that is not a usable address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidAddress {
    /// Position of the entry in the list, counting from 0. Empty entries
    /// (such as after a trailing comma) are not counted.
    pub index: usize,
    /// The entry as typed, trimmed, with control characters removed and cut
    /// to 320 chars, so it can be shown back to the user.
    pub input: String,
    /// What is wrong with it.
    pub problem: AddressProblem,
}

/// One entry of a list, parsed or not, with the text it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressEntry {
    /// The entry as typed, trimmed. Control characters are kept here so the
    /// caller can see exactly what was typed; never put this in a header.
    pub text: String,
    /// The address, or what is wrong with it.
    pub result: Result<Address, AddressProblem>,
}

/// Entries of a list and any text after the last separator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitList {
    /// Entries that ended with a separator, or every entry when the caller
    /// asked for the whole input.
    pub entries: Vec<AddressEntry>,
    /// Text after the last separator, when the caller did not ask for the
    /// whole input. Empty otherwise.
    pub rest: String,
}

/// Parses a recipient list. Returns every address, or every invalid entry
/// (with its position) if there are any. Empty entries are skipped, so
/// `"a@example.org,"` is one address.
pub fn parse_address_list(input: &str) -> Result<Vec<Address>, Vec<InvalidAddress>> {
    if input.len() > MAX_LIST_BYTES {
        return Err(vec![InvalidAddress {
            index: 0,
            input: echo(input),
            problem: AddressProblem::TooLong,
        }]);
    }
    let entries = split_address_list(input, true).entries;
    let mut good = Vec::with_capacity(entries.len());
    let mut bad = Vec::new();
    for (index, entry) in entries.into_iter().enumerate() {
        let problem = if index >= MAX_ENTRIES {
            Err(AddressProblem::TooMany)
        } else {
            entry.result
        };
        match problem {
            Ok(address) => good.push(address),
            Err(problem) => bad.push(InvalidAddress {
                index,
                input: echo(&entry.text),
                problem,
            }),
        }
    }
    if bad.is_empty() {
        Ok(good)
    } else {
        Err(bad)
    }
}

/// Splits `input` at commas and semicolons that are outside quotes and
/// angle brackets, and parses each entry.
///
/// With `whole` set, the text after the last separator is an entry too.
/// Without it, that text is returned in [`SplitList::rest`], for a field
/// that turns finished entries into chips as the user types.
///
/// Input over [`MAX_LIST_BYTES`] gives one entry with
/// [`AddressProblem::TooLong`].
pub fn split_address_list(input: &str, whole: bool) -> SplitList {
    if input.len() > MAX_LIST_BYTES {
        return SplitList {
            entries: vec![AddressEntry {
                text: echo(input),
                result: Err(AddressProblem::TooLong),
            }],
            rest: String::new(),
        };
    }
    let mut entries = Vec::new();
    let mut start = 0;
    let mut in_quote = false;
    let mut in_angle = false;
    let mut escaped = false;
    for (i, c) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_quote => escaped = true,
            '"' if !in_angle => in_quote = !in_quote,
            '<' if !in_quote => in_angle = true,
            '>' if !in_quote => in_angle = false,
            ',' | ';' if !in_quote && !in_angle => {
                push_entry(&mut entries, input.get(start..i).unwrap_or_default());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    let tail = input.get(start..).unwrap_or_default();
    if whole {
        push_entry(&mut entries, tail);
        SplitList {
            entries,
            rest: String::new(),
        }
    } else {
        SplitList {
            entries,
            rest: tail.trim_start().to_owned(),
        }
    }
}

fn push_entry(entries: &mut Vec<AddressEntry>, raw: &str) {
    let text = raw.trim();
    if text.is_empty() {
        return;
    }
    entries.push(AddressEntry {
        text: text.to_owned(),
        result: parse_entry(text),
    });
}

/// Whether `c` can't be in an address as one is shown or sent (#2561,
/// #2563): a control character (C0, C1, DEL, tab and line breaks too), the
/// line and paragraph separators U+2028 and U+2029, any bidi control
/// ([`crate::is_bidi_control`], the marks too) and anything
/// [`crate::is_invisible`] (zero width, joiners, selectors, tag
/// characters). No valid address holds one: [`check_addr_spec`] takes ASCII
/// only, and a quoted local part could carry one to show a reversed or
/// clean-looking look-alike of another address. Taken on its own: a ZWNJ or
/// ZWJ that an internationalised domain may hold where it is, is kept by
/// [`address_chars`] (#2583).
#[must_use]
pub fn hidden_in_address(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{2028}' | '\u{2029}')
        || crate::is_bidi_control(c)
        || crate::is_invisible(c)
}

/// `address` with each [`hidden_in_address`] character as U+FFFD and
/// nothing else changed, so a forged address shows visibly wrong at the
/// spot and is never cleaned into another, valid one (#2561, #2563). The
/// text keeps its length in chars, so a caller may cut the result; cut the
/// address first and a joiner's context is lost (#2612 review).
///
/// Except a ZWNJ or ZWJ in the domain where IDNA2008 allows it (#2583): the
/// CONTEXTJ rules of RFC 5892 Appendix A.1 and A.2, after a virama or (ZWNJ
/// only) between joining letters, as in Persian or an Indic script. An
/// address received over EAI (RFC 6532) shows as it is. In a label with any
/// other hidden character, or in the local part, it is still U+FFFD.
#[must_use]
pub fn address_chars(address: &str) -> String {
    address_chars_cut(address, usize::MAX)
}

/// [`address_chars`] of the whole `address`, cut to its first `max_chars`
/// chars (#2612 review). A joiner is decided by the domain after the last
/// `@`, which a cut made first could drop; only the domain is read for
/// that, so a long address costs no more than the part that is shown.
#[must_use]
pub fn address_chars_cut(address: &str, max_chars: usize) -> String {
    let kept = joiners_kept(address);
    address
        .char_indices()
        .take(max_chars)
        .map(|(i, c)| {
            // `kept` is in ascending order: a search, so a domain of many
            // joiners costs no more than a scan per character (self-review).
            if hidden_in_address(c) && kept.binary_search(&i).is_err() {
                '\u{FFFD}'
            } else {
                c
            }
        })
        .collect()
}

/// Whether [`address_chars`] shows a U+FFFD in `address`: a hidden
/// character, or a U+FFFD already there.
fn shows_hidden(address: &str) -> bool {
    address.contains('\u{FFFD}') || address_chars(address).contains('\u{FFFD}')
}

/// Longer than any domain can be in UTF-8: 253 A-label octets come from at
/// most a few hundred code points of 4 bytes or fewer.
const MAX_IDN_DOMAIN_BYTES: usize = 1024;

/// The dots other than `.` that IDNA treats as label separators (UTS #46):
/// ideographic, fullwidth and halfwidth full stops.
pub const IDNA_DOTS: [char; 3] = ['\u{3002}', '\u{FF0E}', '\u{FF61}'];

/// Characters drawn as a full stop that aren't one (#976, and #990 review):
/// the ones Unicode's `confusables.txt` maps to `.`. One dot leader, small
/// full stop, Syriac supralinear and sublinear full stops, Vai full stop,
/// Kharoshthi punctuation dot, Arabic-Indic and extended Arabic-Indic zero,
/// Lisu tone mark, and the word separator middle dot.
pub const DOT_LOOKALIKES: [char; 10] = [
    '\u{2024}',
    '\u{FE52}',
    '\u{0701}',
    '\u{0702}',
    '\u{A60E}',
    '\u{10A50}',
    '\u{0660}',
    '\u{06F0}',
    '\u{A4F8}',
    '\u{2E31}',
];

/// The [`DOT_LOOKALIKES`] that are letters or digits, not punctuation: the
/// Arabic-Indic and extended Arabic-Indic zeros and the Lisu tone mark.
/// They are written in ordinary names and numbers, and IDNA allows them in
/// a label, so they are no dot in a name (#2673 self-review).
const DOT_LOOKALIKE_LETTERS: [char; 3] = ['\u{0660}', '\u{06F0}', '\u{A4F8}'];

/// Middle dots that are no letter in any name (#2689): the Greek ano
/// teleia, the hyphenation point, the bullet operator and the dot operator.
/// The middle dot itself and the katakana middle dots are, in places
/// ([`crate::reads_as_dot_between`]).
const MIDDLE_DOTS: [char; 4] = ['\u{0387}', '\u{2027}', '\u{2219}', '\u{22C5}'];

/// Whether `c` reads as a dot in a sender name wherever it is: `.`, a dot
/// IDNA treats as a label separator ([`IDNA_DOTS`]), punctuation drawn like
/// a full stop (the [`DOT_LOOKALIKES`] other than the letters and digits
/// among them), or a middle dot no name writes (#2689). The characters that
/// read as a dot only in places are [`crate::reads_as_dot_between`]'s;
/// the sender-name check (`mailcrane-core`'s `phishing::display_name`) and
/// the snooze store's kept sender both ask that (#2673), so they agree.
#[must_use]
pub fn reads_as_dot(c: char) -> bool {
    c == '.'
        || IDNA_DOTS.contains(&c)
        || MIDDLE_DOTS.contains(&c)
        || (DOT_LOOKALIKES.contains(&c) && !DOT_LOOKALIKE_LETTERS.contains(&c))
}

/// ZWNJ or ZWJ: the two hidden characters an internationalised domain may
/// hold where IDNA2008's CONTEXTJ rules allow it (#2583).
#[must_use]
pub fn is_idn_joiner(c: char) -> bool {
    matches!(c, '\u{200C}' | '\u{200D}')
}

/// The byte offsets in `address`, in ascending order, of the joiners its
/// domain (after the last `@`) may hold where they are (#2583). A label's
/// joiners are kept only when UTS #46 processing, which applies CONTEXTJ
/// (`CheckJoiners`), finds no error in the label and keeps every one of
/// them, and the label has no other hidden character: one refused joiner
/// shows them all, never the reverse.
fn joiners_kept(address: &str) -> Vec<usize> {
    let Some(at) = address.rfind('@') else {
        return Vec::new();
    };
    let domain_start = at + 1;
    idn_joiners_kept(address.get(domain_start..).unwrap_or_default())
        .into_iter()
        .map(|i| domain_start + i)
        .collect()
}

/// The byte offsets in `domain`, in ascending order, of the joiners it may
/// hold where they are: [`address_chars`]'s rule for an address's domain,
/// for text that is only a domain, such as one a display name claims
/// (#2614).
#[must_use]
pub fn idn_joiners_kept(domain: &str) -> Vec<usize> {
    // Far past the longest domain (253 octets as an A-label): none is kept,
    // so a hostile one costs a length check, not IDNA (#2612 review).
    if domain.len() > MAX_IDN_DOMAIN_BYTES || !domain.chars().any(is_idn_joiner) {
        return Vec::new();
    }
    let count = |s: &str| s.chars().filter(|&c| is_idn_joiner(c)).count();
    let mut kept = Vec::new();
    let mut start = 0;
    for label in domain.split('.') {
        let joiners = count(label);
        let clean = !label
            .chars()
            .any(|c| hidden_in_address(c) && !is_idn_joiner(c));
        if joiners > 0 && clean && {
            let (shown, checked) = idna::domain_to_unicode(label);
            checked.is_ok() && count(&shown) == joiners
        } {
            kept.extend(
                label
                    .char_indices()
                    .filter(|&(_, c)| is_idn_joiner(c))
                    .map(|(i, _)| start + i),
            );
        }
        start += label.len() + 1;
    }
    kept
}

/// Parses one trimmed, non-empty entry.
fn parse_entry(text: &str) -> Result<Address, AddressProblem> {
    // Checked first, so a line break is always reported as such and never
    // reaches a header (AGENTS.md §4.6). A tab is only spacing. The address
    // itself gets the wider [`hidden_in_address`] check in
    // [`check_addr_spec`]; a name keeps what it could hold before (#2563
    // self-review: a right-to-left name wrapped in an embedding or an
    // isolate, as other apps paste it, still sends, and an incoming
    // Disposition-Notification-To or Return-Path with one is still read).
    // The line and paragraph separators are checked here, on the whole
    // entry, because `trim` would take one off the end of the address
    // before that check saw it.
    if text
        .chars()
        .any(|c| (c.is_control() && c != '\t') || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(AddressProblem::ControlCharacter);
    }
    let (name, address) = match text.rfind('<') {
        Some(open) if !inside_quotes(text, open) => {
            let after = text.get(open + 1..).unwrap_or_default();
            let close = after.find('>').ok_or(AddressProblem::Malformed)?;
            if !after.get(close + 1..).unwrap_or_default().trim().is_empty() {
                return Err(AddressProblem::Malformed);
            }
            let name = parse_name(text.get(..open).unwrap_or_default())?;
            (name, after.get(..close).unwrap_or_default().trim())
        }
        _ => {
            // The whole entry is the address: a hidden character in it is
            // that problem, even in a quoted local part this parser
            // doesn't take (#2563).
            if shows_hidden(text) {
                return Err(AddressProblem::ControlCharacter);
            }
            if text.contains('"') || text.contains('>') {
                return Err(AddressProblem::Malformed);
            }
            (None, text)
        }
    };
    check_addr_spec(address)?;
    Ok(Address {
        name,
        email: address.to_owned(),
    })
}

/// Whether byte `pos` of `text` is inside a quoted string.
fn inside_quotes(text: &str, pos: usize) -> bool {
    let mut in_quote = false;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if i >= pos {
            break;
        }
        if escaped {
            escaped = false;
        } else if c == '\\' && in_quote {
            escaped = true;
        } else if c == '"' {
            in_quote = !in_quote;
        }
    }
    in_quote
}

/// The display name before `<`: a quoted string, or plain words. Returns
/// `None` for an empty name.
fn parse_name(raw: &str) -> Result<Option<String>, AddressProblem> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let name = if let Some(inner) = raw.strip_prefix('"') {
        let mut out = String::new();
        let mut escaped = false;
        let mut closed_at = None;
        for (i, c) in inner.char_indices() {
            if escaped {
                out.push(c);
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                closed_at = Some(i);
                break;
            } else {
                out.push(c);
            }
        }
        let close = closed_at.ok_or(AddressProblem::Malformed)?;
        if !inner.get(close + 1..).unwrap_or_default().trim().is_empty() {
            return Err(AddressProblem::Malformed);
        }
        out
    } else {
        if raw.contains('"') {
            return Err(AddressProblem::Malformed);
        }
        raw.to_owned()
    };
    let name: String = name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_NAME_CHARS)
        .collect();
    Ok(Some(name).filter(|n| !n.is_empty()))
}

/// RFC 5322 §3.2.3 `atext`.
fn is_atext(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c)
}

/// Checks `local@domain`: a dot-atom local part (RFC 5322 §3.4.1) and a
/// host name (RFC 1035 §2.3.1, RFC 5321 §4.1.2), within the RFC 5321 size
/// limits. Used both for typed input and before building a message.
pub fn check_addr_spec(address: &str) -> Result<(), AddressProblem> {
    // A hidden character, or its U+FFFD, is one accurate problem wherever
    // it is (#2563): never `NonAscii` or `InvalidLocalPart`, which would
    // read as a typo.
    if shows_hidden(address) {
        return Err(AddressProblem::ControlCharacter);
    }
    if !address.is_ascii() {
        return Err(AddressProblem::NonAscii);
    }
    if address.len() > MAX_ADDRESS {
        return Err(AddressProblem::TooLong);
    }
    let mut parts = address.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(AddressProblem::MissingAt);
    };
    let local_ok = !local.is_empty()
        && local.len() <= MAX_LOCAL
        && local
            .split('.')
            .all(|atom| !atom.is_empty() && atom.chars().all(is_atext));
    if !local_ok {
        return Err(AddressProblem::InvalidLocalPart);
    }
    let domain_ok = !domain.is_empty()
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= MAX_LABEL
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        });
    if !domain_ok {
        return Err(AddressProblem::InvalidDomain);
    }
    Ok(())
}

fn echo(text: &str) -> String {
    text.trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_ECHO_CHARS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(name: Option<&str>, email: &str) -> Address {
        Address {
            name: name.map(str::to_owned),
            email: email.to_owned(),
        }
    }

    #[test]
    fn accepts_the_usual_forms() {
        let cases: &[(&str, Vec<Address>)] = &[
            ("ann@example.org", vec![addr(None, "ann@example.org")]),
            ("  ann@example.org  ", vec![addr(None, "ann@example.org")]),
            ("<ann@example.org>", vec![addr(None, "ann@example.org")]),
            (
                "Ann Example <ann@example.org>",
                vec![addr(Some("Ann Example"), "ann@example.org")],
            ),
            (
                "\"Example, Ann\" <ann@example.org>",
                vec![addr(Some("Example, Ann"), "ann@example.org")],
            ),
            (
                "\"Ann \\\"The Ace\\\" E.\" <ann@example.org>",
                vec![addr(Some("Ann \"The Ace\" E."), "ann@example.org")],
            ),
            (
                "Zoë Ångström <zoe@example.org>",
                vec![addr(Some("Zoë Ångström"), "zoe@example.org")],
            ),
            (
                "a@example.org, b@example.net; Cé <c@example.com>",
                vec![
                    addr(None, "a@example.org"),
                    addr(None, "b@example.net"),
                    addr(Some("Cé"), "c@example.com"),
                ],
            ),
            (
                "a@example.org,,; ,b@example.org,",
                vec![addr(None, "a@example.org"), addr(None, "b@example.org")],
            ),
            ("", vec![]),
            (
                "first.last+tag@mail.example.org",
                vec![addr(None, "first.last+tag@mail.example.org")],
            ),
            (
                "Ann   Example\t<ann@example.org>",
                vec![addr(Some("Ann Example"), "ann@example.org")],
            ),
            (
                "\"\" <ann@example.org>",
                vec![addr(None, "ann@example.org")],
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(
                parse_address_list(input).as_ref(),
                Ok(expected),
                "input: {input:?}"
            );
        }
    }

    #[test]
    fn reports_each_invalid_entry() {
        use AddressProblem::*;
        let cases: &[(&str, AddressProblem)] = &[
            ("ann", MissingAt),
            ("ann@b@example.org", MissingAt),
            ("@example.org", InvalidLocalPart),
            ("ann.@example.org", InvalidLocalPart),
            ("a..b@example.org", InvalidLocalPart),
            ("a b@example.org", InvalidLocalPart),
            ("ann@", InvalidDomain),
            ("ann@example..org", InvalidDomain),
            ("ann@-example.org", InvalidDomain),
            ("ann@exa_mple.org", InvalidDomain),
            ("ann@example.org.", InvalidDomain),
            ("zoë@example.org", NonAscii),
            ("ann@exämple.org", NonAscii),
            ("Ann <ann@example.org", Malformed),
            ("Ann <ann@example.org> extra", Malformed),
            ("\"Ann <ann@example.org>", Malformed),
            ("\"Ann\" Bee <ann@example.org>", Malformed),
            ("ann@example.org>", Malformed),
            (
                "Ann\r\nBcc: x@example.org <ann@example.org>",
                ControlCharacter,
            ),
            ("ann@example.org\r\nBcc: x@example.org", ControlCharacter),
            ("Ann\0 <ann@example.org>", ControlCharacter),
        ];
        for (input, problem) in cases {
            let got = parse_address_list(input);
            assert_eq!(
                got,
                Err(vec![InvalidAddress {
                    index: 0,
                    input: echo(input),
                    problem: *problem
                }]),
                "input: {input:?}"
            );
        }
    }

    /// #2563: every character that hides or reorders part of an address is
    /// one problem, wherever it sits in the address; in a name, a bidi
    /// mark, an embedding, an isolate or a joiner is not.
    #[test]
    fn a_hidden_character_in_an_address_is_a_control_character() {
        let flagged = [
            "\"x\u{202e}gro.elpmaxe@evil\"@example.net",
            "ann@example\u{2028}.org",
            "ann\u{2029}@example.org",
            "a\u{200e}nn@example.org",
            "ann@exa\u{200f}mple.org",
            "a\u{200b}nn@example.org",
            "ann@exam\u{200b}ple.org",
            "a\u{200d}nn@example.org",
            "ann\u{feff}@example.org",
            "ann\u{fe0f}@example.org",
            "ann\u{e0041}@example.org",
            "ann@compa\u{1b}ny.example.com",
            "ann\u{85}@example.org",
            "ann\u{7f}@example.org",
            "Ann <a\u{200b}nn@example.org>",
            "Ann <ann@example.org\u{2028}>",
            "Ann <ann@compa\u{FFFD}ny.example.com>",
            "ann@compa\u{FFFD}ny.example.com",
            "\"x\u{FFFD}gro.elpmaxe@evil\"@example.net",
            "\"a\u{200b}b\"@example.net",
        ];
        for input in flagged {
            let split = split_address_list(input, true);
            assert_eq!(
                split.entries[0].result,
                Err(AddressProblem::ControlCharacter),
                "input: {input:?}"
            );
        }
        for kept in [
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd}\u{200f} <ann@example.org>",
            "Ann \u{1f468}\u{200d}\u{1f469} <ann@example.org>",
            "Ann\u{202e} <ann@example.org>",
            "\"Ann\u{2066}\" <ann@example.org>",
            "\u{2068}Ann\u{2069} <ann@example.org>",
            "\"\u{202b}\u{5e9}\u{5dc}\u{5d5}\u{5dd}\u{202c}\" <ann@example.org>",
            "Zo\u{eb} <zoe@example.org>",
        ] {
            assert!(
                split_address_list(kept, true).entries[0].result.is_ok(),
                "input: {kept:?}"
            );
        }
    }

    #[test]
    fn address_chars_shows_each_hidden_character_and_keeps_the_rest() {
        assert_eq!(
            address_chars("ceo@compa\u{1b}ny.example.com"),
            "ceo@compa\u{FFFD}ny.example.com"
        );
        assert_eq!(
            address_chars("\"x\u{202e}gro.elpmaxe@evil\"@example.net"),
            "\"x\u{FFFD}gro.elpmaxe@evil\"@example.net"
        );
        assert_eq!(
            address_chars("\"a b\"@x\t\u{200b}"),
            "\"a b\"@x\u{FFFD}\u{FFFD}"
        );
        assert_eq!(
            address_chars("zo\u{eb}@b\u{fc}cher.de"),
            "zo\u{eb}@b\u{fc}cher.de"
        );
    }

    /// #2583: a ZWNJ or ZWJ that IDNA2008's CONTEXTJ rules allow in a
    /// domain label (RFC 5892 Appendix A.1, A.2) shows as it is; anywhere
    /// else it is still U+FFFD.
    #[test]
    fn address_chars_keeps_a_joiner_an_idn_domain_allows() {
        // Persian: ZWNJ between Farsi yeh and khah, both dual joining.
        let persian = "ali@\u{0645}\u{06cc}\u{200c}\u{062e}\u{0648}\u{0627}\u{0647}\u{0645}.ir";
        assert_eq!(address_chars(persian), persian);
        // Devanagari: ZWJ (and ZWNJ) after a virama.
        let hindi = "ali@\u{0915}\u{094d}\u{200d}\u{0937}.\u{0915}\u{094d}\u{200c}\u{0937}.in";
        assert_eq!(address_chars(hindi), hindi);
        // Latin letters don't join: shown.
        assert_eq!(
            address_chars("ali@exa\u{200c}mple.com"),
            "ali@exa\u{FFFD}mple.com"
        );
        assert_eq!(
            address_chars("ali@exa\u{200d}mple.com"),
            "ali@exa\u{FFFD}mple.com"
        );
        // ZWJ between Persian letters: only after a virama.
        assert_eq!(
            address_chars("ali@\u{06cc}\u{200d}\u{062e}.ir"),
            "ali@\u{06cc}\u{FFFD}\u{062e}.ir"
        );
        // In the local part, at a label's start, or beside another hidden
        // character: shown.
        assert_eq!(
            address_chars("\u{06cc}\u{200c}\u{062e}@example.ir"),
            "\u{06cc}\u{FFFD}\u{062e}@example.ir"
        );
        assert_eq!(
            address_chars("ali@\u{200c}\u{062e}.ir"),
            "ali@\u{FFFD}\u{062e}.ir"
        );
        assert_eq!(
            address_chars("ali@\u{06cc}\u{200c}\u{062e}\u{200b}.ir"),
            "ali@\u{06cc}\u{FFFD}\u{062e}\u{FFFD}.ir"
        );
        // A label IDNA refuses for another reason (it starts with a
        // combining mark, UTS #46 4.1 criterion 6) shows its joiners too.
        assert_eq!(
            address_chars("ali@\u{0301}\u{06cc}\u{200c}\u{062e}.ir"),
            "ali@\u{0301}\u{06cc}\u{FFFD}\u{062e}.ir"
        );
        // A cut keeps the whole address's marks; a domain past any real
        // length keeps no joiner.
        let cut = address_chars_cut(
            &format!("\"{}@\u{0915}\u{094d}\u{200d}\"@x.org", "a".repeat(10)),
            15,
        );
        assert_eq!(
            cut,
            format!("\"{}@\u{0915}\u{094d}\u{FFFD}", "a".repeat(10))
        );
        let huge = format!("a@{}.ir", "\u{06cc}\u{200c}\u{062e}".repeat(200));
        assert!(address_chars(&huge).contains('\u{FFFD}'));
        // Many allowed joiners in one domain.
        let long = format!("a@{}.ir", "\u{06cc}\u{200c}\u{062e}".repeat(20));
        assert_eq!(address_chars(&long), long);
        // Typed, it isn't a hidden character: only an address this app
        // can't send to yet.
        assert_eq!(check_addr_spec(persian), Err(AddressProblem::NonAscii));
        assert_eq!(
            check_addr_spec("ali@exa\u{200c}mple.com"),
            Err(AddressProblem::ControlCharacter)
        );
    }

    #[test]
    fn reports_positions_of_bad_entries_among_good_ones() {
        let got = parse_address_list("a@example.org, nope, b@example.org; x@");
        assert_eq!(
            got,
            Err(vec![
                InvalidAddress {
                    index: 1,
                    input: "nope".into(),
                    problem: AddressProblem::MissingAt
                },
                InvalidAddress {
                    index: 3,
                    input: "x@".into(),
                    problem: AddressProblem::InvalidDomain
                },
            ])
        );
    }

    #[test]
    fn limits_are_enforced() {
        // #1057: a local part over 64 characters is accepted (bulk mail's VERP tokens); the
        // whole address is still at most 254.
        let long_local = format!("{}@example.org", "a".repeat(100));
        assert!(parse_address_list(&long_local).is_ok());
        let too_long_local = format!("{}@example.org", "a".repeat(250));
        assert_eq!(
            parse_address_list(&too_long_local).map_err(|e| e[0].problem),
            Err(AddressProblem::TooLong)
        );
        let long = format!("a@{}.org", "b.".repeat(130));
        assert_eq!(
            parse_address_list(&long).map_err(|e| e[0].problem),
            Err(AddressProblem::TooLong)
        );
        let huge = "a@example.org,".repeat(MAX_LIST_BYTES / 10);
        assert_eq!(
            parse_address_list(&huge).map_err(|e| e[0].problem),
            Err(AddressProblem::TooLong)
        );
        let many = "a@example.org,".repeat(MAX_ENTRIES + 2);
        let errors = parse_address_list(&many).err().unwrap_or_default();
        assert_eq!(errors.len(), 2);
        assert!(errors.iter().all(|e| e.problem == AddressProblem::TooMany));
        assert_eq!(errors[0].index, MAX_ENTRIES);
    }

    #[test]
    fn split_keeps_unfinished_text() {
        let split = split_address_list("a@example.org, \"Doe, J", false);
        assert_eq!(split.entries.len(), 1);
        assert_eq!(split.rest, "\"Doe, J");

        let split = split_address_list("\"Doe, J\" <j@example.org>; b", false);
        assert_eq!(
            split.entries[0].result,
            Ok(addr(Some("Doe, J"), "j@example.org"))
        );
        assert_eq!(split.rest, "b");

        let split = split_address_list("nope,", false);
        assert_eq!(split.entries[0].text, "nope");
        assert_eq!(split.entries[0].result, Err(AddressProblem::MissingAt));
        assert_eq!(split.rest, "");
    }

    #[test]
    fn echo_never_contains_line_breaks() {
        let errors = parse_address_list("x\r\ny").err().unwrap_or_default();
        assert_eq!(errors[0].input, "xy");
    }

    mod prop {
        use super::super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn never_panics_and_valid_output_is_clean(s in "\\PC{0,200}|[a-z@<>\",; \r\n\\\\]{0,60}") {
                if let Ok(list) = parse_address_list(&s) {
                    for a in list {
                        prop_assert!(check_addr_spec(&a.email).is_ok());
                        let name = a.name.unwrap_or_default();
                        prop_assert!(!name.chars().any(|c| c.is_control()));
                    }
                }
                let _ = split_address_list(&s, false);
            }

            /// #2563: a valid address, and so any address with nothing
            /// hidden in it, comes out of [`address_chars`] byte for byte.
            #[test]
            fn address_chars_keeps_a_valid_address(
                s in "[a-zA-Z0-9!#$%&'*+/=?^_`{|}~-]{1,20}(\\.[a-z0-9]{1,8}){0,2}@[a-z0-9]{1,15}(\\.[a-z]{2,6}){1,2}"
            ) {
                prop_assert!(check_addr_spec(&s).is_ok(), "{s}");
                prop_assert_eq!(address_chars(&s), s);
            }
        }
    }
}
