//! Parsing a search query. Never fails: anything it doesn't understand is
//! searched as words.

use mailcrane_store::{ColourLabel, FolderRole};

/// A parsed query.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    /// Free words, in order; the last one is matched as a prefix.
    pub words: Vec<String>,
    /// `"exact phrases"`.
    pub phrases: Vec<String>,
    /// `from:` values.
    pub from: Vec<String>,
    /// `to:` values (To and Cc).
    pub to: Vec<String>,
    /// `subject:` values.
    pub subject: Vec<String>,
    /// `has:attachment`.
    pub has_attachment: bool,
    /// `is:unread`.
    pub unread: bool,
    /// `is:flagged`.
    pub flagged: bool,
    /// `after:YYYY-MM-DD`, as Unix seconds at midnight UTC.
    pub after: Option<i64>,
    /// `before:YYYY-MM-DD`, as Unix seconds at midnight UTC.
    pub before: Option<i64>,
    /// `in:<folder>`.
    pub folder: Option<String>,
    /// `account:<address or name>` (M4-21).
    pub account: Option<String>,
    /// `label:<colour>` (#262): each must be set, on the server or kept on
    /// this device.
    pub labels: Vec<ColourLabel>,
    /// The value of each `after:`/`before:` this couldn't read as a date
    /// (#1406), so the app can say so: at most [`MAX_UNREADABLE_DATES`], in
    /// order, each cut to [`MAX_UNREADABLE_DATE_CHARS`] characters, without
    /// control or invisible characters. The token is still searched as a
    /// word, as before.
    pub unreadable_dates: Vec<String>,
}

/// Most unreadable dates listed in [`SearchQuery::unreadable_dates`].
pub const MAX_UNREADABLE_DATES: usize = 3;
/// Longest unreadable date listed, in characters.
pub const MAX_UNREADABLE_DATE_CHARS: usize = 40;

/// The folder role `in:<value>` names (#1404), so `in:spam` finds the folder
/// the drawer calls Spam whatever the server calls it. The whole value,
/// trimmed, ASCII case-insensitive; the keywords are English, as the drawer
/// shows (a translated drawer name doesn't match a role, only by name).
pub fn role_for_keyword(value: &str) -> Option<FolderRole> {
    let v = value.trim().to_ascii_lowercase();
    match v.as_str() {
        "inbox" => Some(FolderRole::Inbox),
        "drafts" | "draft" => Some(FolderRole::Drafts),
        "sent" => Some(FolderRole::Sent),
        "archive" => Some(FolderRole::Archive),
        "spam" | "junk" => Some(FolderRole::Spam),
        "trash" | "bin" | "deleted" => Some(FolderRole::Trash),
        "all" | "all mail" | "allmail" => Some(FolderRole::All),
        _ => None,
    }
}

/// `value` as [`SearchQuery::unreadable_dates`] lists it: without control or
/// invisible characters (bidi controls among them, so the value can't
/// reorder the note around it; the app isolates what is left), cut to
/// [`MAX_UNREADABLE_DATE_CHARS`]. An emoji's own variation selector, as in
/// ❤️, stays ([`mailcrane_mime::is_kept_joiner`], #1498 review).
fn shown_date(value: &str) -> String {
    use mailcrane_mime::joiner::{VS15, VS16};
    let chars: Vec<char> = value.chars().collect();
    chars
        .iter()
        .enumerate()
        .filter(|&(i, &c)| {
            !c.is_control()
                && (!mailcrane_mime::is_invisible(c)
                    || (matches!(c, VS15 | VS16) && mailcrane_mime::is_kept_joiner(&chars, i)))
        })
        .map(|(_, &c)| c)
        .take(MAX_UNREADABLE_DATE_CHARS)
        .collect()
}

/// The colour flag `value` names (#262): its English name (`important`,
/// `work`, `personal`, `todo` or `to-do`, `later`) or its keyword
/// (`$label2`), ignoring case. Localised names aren't read: the chip writes
/// the English one.
pub fn label_named(value: &str) -> Option<ColourLabel> {
    let v = value.trim().to_ascii_lowercase();
    match v.as_str() {
        "important" => Some(ColourLabel::Important),
        "work" => Some(ColourLabel::Work),
        "personal" => Some(ColourLabel::Personal),
        "todo" | "to-do" | "to_do" => Some(ColourLabel::ToDo),
        "later" => Some(ColourLabel::Later),
        other => ColourLabel::from_keyword(other),
    }
}

/// The English name `label:` takes for `label`, as the chips write it.
pub fn label_key(label: ColourLabel) -> &'static str {
    match label {
        ColourLabel::Important => "important",
        ColourLabel::Work => "work",
        ColourLabel::Personal => "personal",
        ColourLabel::ToDo => "todo",
        ColourLabel::Later => "later",
    }
}

impl SearchQuery {
    /// Whether the query asks for anything at all.
    pub fn is_empty(&self) -> bool {
        *self == SearchQuery::default()
    }
}

/// Longest query looked at, in characters; the rest is ignored.
const MAX_QUERY_CHARS: usize = 1_000;
/// Most terms used; more add little and slow the search.
const MAX_TERMS: usize = 32;

/// Splits `text` into tokens: whitespace-separated, with `"..."` kept whole
/// (and `key:"..."` too). An unbalanced quote runs to the end.
fn tokens(text: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut was_quoted = false;
    for c in text.chars().take(MAX_QUERY_CHARS) {
        match c {
            '"' => {
                if quoted {
                    quoted = false;
                } else {
                    quoted = true;
                    was_quoted = true;
                }
            }
            c if c.is_whitespace() && !quoted => {
                if !current.is_empty() {
                    out.push((std::mem::take(&mut current), was_quoted));
                }
                was_quoted = false;
            }
            c if c.is_control() => {}
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push((current, was_quoted));
    }
    out
}

/// `YYYY-MM-DD` as Unix seconds at midnight UTC.
fn parse_date(text: &str) -> Option<i64> {
    let mut parts = text.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let max_day = *days_in_month.get(usize::try_from(month - 1).ok()?)?;
    if day == 0 || day > max_day {
        return None;
    }
    // Days from civil (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400)
}

/// `days` since 1970-01-01 as `YYYY-MM-DD`, or `None` outside years
/// 1–9999 (what [`parse_date`] accepts).
pub fn format_day(days: i64) -> Option<String> {
    // Civil from days (Howard Hinnant's algorithm).
    let z = days.checked_add(719_468)?;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe.checked_add(era.checked_mul(400)?)? + i64::from(month <= 2);
    if !(1..=9999).contains(&year) {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// A filter the search chips can add or remove (M4-21).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// `from:<value>`.
    From,
    /// `has:attachment`.
    HasAttachment,
    /// `is:unread`.
    Unread,
    /// `is:flagged`.
    Flagged,
    /// `after:<YYYY-MM-DD>`.
    After,
    /// `before:<YYYY-MM-DD>`.
    Before,
    /// `account:<value>`.
    Account,
    /// `label:<colour>` (#262): one at a time from the chip.
    Label,
}

impl Filter {
    /// The key, and for on/off filters the one value they take.
    fn key_value(self) -> (&'static str, Option<&'static str>) {
        match self {
            Filter::From => ("from", None),
            Filter::HasAttachment => ("has", Some("attachment")),
            Filter::Unread => ("is", Some("unread")),
            Filter::Flagged => ("is", Some("flagged")),
            Filter::After => ("after", None),
            Filter::Before => ("before", None),
            Filter::Account => ("account", None),
            Filter::Label => ("label", None),
        }
    }

    /// Whether `token` is this filter (an empty `from:` being typed counts).
    /// For `label:`, only a colour flag: a typed `label:pony` is the user's
    /// word and stays (#1055 self-review).
    fn matches(self, token: &str) -> bool {
        let Some((key, value)) = token.split_once(':') else {
            return false;
        };
        let (want_key, want_value) = self.key_value();
        key.eq_ignore_ascii_case(want_key)
            && want_value.is_none_or(|w| value.trim().eq_ignore_ascii_case(w))
            && (self != Filter::Label || value.trim().is_empty() || label_named(value).is_some())
    }
}

/// A token written back as query text, quoted where it has spaces.
fn render(token: &str, quoted: bool) -> String {
    match token.split_once(':') {
        Some((key, value)) if quoted || value.chars().any(char::is_whitespace) => {
            format!("{key}:\"{value}\"")
        }
        _ if quoted => format!("\"{token}\""),
        _ => token.to_owned(),
    }
}

/// `text` with every `filter` term removed, then `filter` added with
/// `value` when it is `Some` (for on/off filters any `Some` turns it on).
/// Everything else in `text` is kept, in order. A value is cleaned of
/// quotes and control characters; an empty value adds nothing.
pub fn with_filter(text: &str, filter: Filter, value: Option<&str>) -> String {
    let mut parts: Vec<String> = tokens(text)
        .into_iter()
        .filter(|(token, _)| !filter.matches(token))
        .map(|(token, quoted)| render(&token, quoted))
        .collect();
    if let Some(value) = value {
        let (key, fixed) = filter.key_value();
        let clean: String = fixed
            .unwrap_or(value)
            .chars()
            .filter(|c| *c != '"' && !c.is_control())
            .take(MAX_QUERY_CHARS)
            .collect();
        let clean = clean.trim();
        if !clean.is_empty() {
            parts.push(render(&format!("{key}:{clean}"), false));
        }
    }
    parts.join(" ")
}

/// Parses `text`. See [`SearchQuery`] for what's understood.
pub fn parse_query(text: &str) -> SearchQuery {
    let mut q = SearchQuery::default();
    for (token, quoted) in tokens(text).into_iter().take(MAX_TERMS) {
        // A whole quoted token is a phrase, whatever it contains.
        if quoted && !token.contains(':') {
            q.phrases.push(token);
            continue;
        }
        let Some((key, value)) = token.split_once(':') else {
            q.words.push(token);
            continue;
        };
        let value = value.trim();
        let handled = match (key.to_ascii_lowercase().as_str(), value) {
            // An empty `label:` is no colour filter, and the token goes (#1059); any other empty
            // operator stays a word.
            ("label", "") => true,
            (_, "") => false,
            ("from", v) => {
                q.from.push(v.to_owned());
                true
            }
            ("to" | "cc", v) => {
                q.to.push(v.to_owned());
                true
            }
            ("subject", v) => {
                q.subject.push(v.to_owned());
                true
            }
            ("in", v) => {
                q.folder = Some(v.to_owned());
                true
            }
            ("account", v) => {
                q.account = Some(v.to_owned());
                true
            }
            ("label", v) => match label_named(v) {
                Some(label) => {
                    if !q.labels.contains(&label) {
                        q.labels.push(label);
                    }
                    true
                }
                None => false,
            },
            ("has", v) if v.eq_ignore_ascii_case("attachment") => {
                q.has_attachment = true;
                true
            }
            ("is", v) if v.eq_ignore_ascii_case("unread") => {
                q.unread = true;
                true
            }
            ("is", v) if v.eq_ignore_ascii_case("flagged") => {
                q.flagged = true;
                true
            }
            ("after" | "before", v) => {
                let date = parse_date(v);
                match date {
                    Some(d) if key.eq_ignore_ascii_case("after") => q.after = Some(d),
                    Some(d) => q.before = Some(d),
                    None => {
                        let shown = shown_date(v);
                        if !shown.is_empty() && q.unreadable_dates.len() < MAX_UNREADABLE_DATES {
                            q.unreadable_dates.push(shown);
                        }
                    }
                }
                date.is_some()
            }
            _ => false,
        };
        if !handled {
            // An unknown key, or a value that doesn't fit it: plain words.
            q.words.push(token);
        }
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_filter_is_understood() {
        let q = parse_query(
            "lunch from:ana@example.org to:bob subject:plans has:attachment is:unread is:flagged \
             after:2026-11-01 before:2026-12-01 in:Work",
        );
        assert_eq!(q.words, ["lunch"]);
        assert_eq!(q.from, ["ana@example.org"]);
        assert_eq!(q.to, ["bob"]);
        assert_eq!(q.subject, ["plans"]);
        assert!(q.has_attachment && q.unread && q.flagged);
        assert_eq!(q.after, Some(1_793_491_200)); // 2026-11-01T00:00:00Z
        assert_eq!(q.before, Some(1_796_083_200)); // 2026-12-01T00:00:00Z
        assert_eq!(q.folder.as_deref(), Some("Work"));
    }

    #[test]
    fn quoted_phrases_and_quoted_values() {
        let q = parse_query(r#"see "the big plan" from:"Ana Lopez" end"#);
        assert_eq!(q.words, ["see", "end"]);
        assert_eq!(q.phrases, ["the big plan"]);
        assert_eq!(q.from, ["Ana Lopez"]);
    }

    #[test]
    fn garbage_never_errors_and_falls_back_to_words() {
        for (input, words) in [
            ("unknown:thing", vec!["unknown:thing"]),
            ("after:yesterday", vec!["after:yesterday"]),
            ("before:2026-02-30", vec!["before:2026-02-30"]),
            ("has:pony", vec!["has:pony"]),
            ("is:", vec!["is:"]),
            ("from:", vec!["from:"]),
            (":", vec![":"]),
        ] {
            assert_eq!(parse_query(input).words, words, "{input}");
        }
        // Unbalanced quote: the rest is one phrase.
        assert_eq!(parse_query(r#"a "open ended"#).phrases, ["open ended"]);
        assert!(parse_query("").is_empty());
        assert!(parse_query("   \t\n").is_empty());
        // Control characters are dropped, and huge input is cut.
        assert_eq!(parse_query("a\u{0}b").words, ["ab"]);
        let huge = "word ".repeat(10_000);
        assert!(parse_query(&huge).words.len() <= MAX_TERMS);
    }

    #[test]
    fn account_filter_is_understood() {
        let q = parse_query("account:work@example.org lunch account:\"Ann Home\"");
        assert_eq!(q.account.as_deref(), Some("Ann Home"), "the last one wins");
        assert_eq!(q.words, ["lunch"]);
    }

    #[test]
    fn filters_are_added_replaced_and_removed_keeping_the_rest() {
        let text = r#"lunch from:ana "big plan" is:unread"#;
        let added = with_filter(text, Filter::HasAttachment, Some(""));
        assert_eq!(
            added,
            r#"lunch from:ana "big plan" is:unread has:attachment"#
        );
        // Turning it on twice leaves one.
        assert_eq!(with_filter(&added, Filter::HasAttachment, Some("")), added);
        // Removing one `is:` keeps the other.
        let flagged = with_filter(&added, Filter::Flagged, Some(""));
        let unflagged = with_filter(&flagged, Filter::Unread, None);
        assert_eq!(
            unflagged,
            r#"lunch from:ana "big plan" has:attachment is:flagged"#
        );
        // Values replace, and get quotes when they have spaces.
        let account = with_filter(text, Filter::Account, Some("Ann Home"));
        assert_eq!(
            account,
            r#"lunch from:ana "big plan" is:unread account:"Ann Home""#
        );
        assert_eq!(parse_query(&account).account.as_deref(), Some("Ann Home"));
        let other = with_filter(&account, Filter::Account, Some("bob@example.org"));
        assert!(
            other.ends_with("is:unread account:bob@example.org"),
            "{other}"
        );
        // Removing `from:` also removes one still being typed.
        assert_eq!(with_filter("from:ana x from:", Filter::From, None), "x");
        // Quoted values survive a rewrite.
        assert_eq!(
            with_filter(r#"from:"Ana Lopez" x"#, Filter::Unread, Some("")),
            r#"from:"Ana Lopez" x is:unread"#
        );
    }

    #[test]
    fn hostile_filter_values_cannot_inject_terms() {
        let text = with_filter("x", Filter::Account, Some("a\" is:flagged \"b\n"));
        let q = parse_query(&text);
        assert!(!q.flagged, "{text}");
        assert_eq!(q.account.as_deref(), Some("a is:flagged b"));
        assert_eq!(with_filter("x", Filter::Account, Some(" \" ")), "x");
    }

    #[test]
    fn days_format_and_round_trip() {
        assert_eq!(format_day(0).as_deref(), Some("1970-01-01"));
        assert_eq!(format_day(20_757).as_deref(), Some("2026-10-31"));
        for days in [-719_162, -1, 0, 59, 10_956, 20_758, 2_932_896] {
            let text = format_day(days).expect("in range");
            assert_eq!(parse_date(&text), Some(days * 86_400), "{text}");
        }
        assert_eq!(format_day(-719_163), None, "year 0");
        assert_eq!(format_day(2_932_897), None, "year 10000");
        assert_eq!(format_day(i64::MAX), None);
        assert_eq!(format_day(i64::MIN), None);
    }

    #[test]
    fn dates_are_validated() {
        assert_eq!(parse_date("1970-01-01"), Some(0));
        assert_eq!(parse_date("2024-02-29"), Some(1_709_164_800));
        assert_eq!(parse_date("2023-02-29"), None);
        assert_eq!(parse_date("2026-13-01"), None);
        assert_eq!(parse_date("2026-1-1"), Some(1_767_225_600));
        assert_eq!(parse_date("20261101"), None);
    }

    /// #1059 item 2: an empty `label:` is no colour filter, and the token goes; the chip treats
    /// it as the filter, so picking a colour replaces it.
    #[test]
    fn an_empty_label_is_no_filter() {
        let empty = parse_query("label:");
        assert!(
            empty.labels.is_empty() && empty.words.is_empty(),
            "{empty:?}"
        );
        assert_eq!(empty, parse_query(""), "the same as an empty query");
        let q = parse_query("label:  invoice");
        assert_eq!(q.words, ["invoice"]);
        assert!(q.labels.is_empty());
        assert_eq!(
            with_filter(
                "lunch label:",
                Filter::Label,
                Some(label_key(ColourLabel::Work))
            ),
            "lunch label:work"
        );
        assert_eq!(with_filter("lunch label:", Filter::Label, None), "lunch");
    }

    #[test]
    fn colour_labels_are_understood_by_name_or_keyword() {
        // #262: English names, either spelling of To do, and the keyword itself.
        let q = parse_query("label:Work label:to-do label:$label5 label:work lunch");
        assert_eq!(
            q.labels,
            [ColourLabel::Work, ColourLabel::ToDo, ColourLabel::Later]
        );
        assert_eq!(q.words, ["lunch"]);
        // Not a colour: a plain word, never an error.
        assert_eq!(parse_query("label:pony").words, ["label:pony"]);
        assert!(parse_query("label:pony").labels.is_empty());
        // The chip adds and removes it.
        let text = with_filter("lunch", Filter::Label, Some(label_key(ColourLabel::ToDo)));
        assert_eq!(text, "lunch label:todo");
        assert_eq!(with_filter(&text, Filter::Label, None), "lunch");
        // A typed word that isn't a colour stays when the chip changes.
        assert_eq!(
            with_filter("label:pony report", Filter::Label, Some("work")),
            "label:pony report label:work"
        );
    }

    #[test]
    fn role_for_keyword_reads_every_role_keyword() {
        // The keywords from #1404's spec and RFC 6154's special-use names.
        for (word, role) in [
            ("inbox", FolderRole::Inbox),
            ("drafts", FolderRole::Drafts),
            ("draft", FolderRole::Drafts),
            ("sent", FolderRole::Sent),
            ("archive", FolderRole::Archive),
            ("spam", FolderRole::Spam),
            ("junk", FolderRole::Spam),
            ("trash", FolderRole::Trash),
            ("bin", FolderRole::Trash),
            ("deleted", FolderRole::Trash),
            ("all", FolderRole::All),
            ("all mail", FolderRole::All),
            ("allmail", FolderRole::All),
            ("SPAM", FolderRole::Spam),
            ("Spam", FolderRole::Spam),
            ("  Junk ", FolderRole::Spam),
            ("All Mail", FolderRole::All),
        ] {
            assert_eq!(role_for_keyword(word), Some(role), "{word:?}");
        }
    }

    #[test]
    fn role_for_keyword_takes_only_a_whole_keyword() {
        for word in [
            "",
            " ",
            "spa",
            "sp",
            "Spam folder",
            "work",
            "[Gmail]/Spam",
            "spam!",
            "ｓｐａｍ",
        ] {
            assert_eq!(role_for_keyword(word), None, "{word:?}");
        }
    }

    #[test]
    fn unreadable_dates_are_listed_and_still_searched() {
        // #1406. The oracle is the calendar: 2026 has no month 13 and February 2026 has
        // 28 days; years run 1 to 9999 in YYYY-MM-DD.
        let q = parse_query("before:abc");
        assert_eq!(q.unreadable_dates, ["abc"]);
        assert_eq!(q.words, ["before:abc"]);
        assert_eq!(q.before, None);
        for (text, value) in [
            ("after:2026-13-45", "2026-13-45"),
            ("before:2026-02-30", "2026-02-30"),
            ("after:yesterday", "yesterday"),
            ("before:0000-01-01", "0000-01-01"),
            ("after:10000-01-01", "10000-01-01"),
            ("before:２０２６-12-01", "２０２６-12-01"),
            ("BEFORE:abc", "abc"),
        ] {
            assert_eq!(parse_query(text).unreadable_dates, [value], "{text}");
        }
        for text in [
            "after:2026-11-01",
            "before:2026-1-5",
            "before:",
            "before:\"\"",
            "lunch",
        ] {
            assert!(parse_query(text).unreadable_dates.is_empty(), "{text}");
        }
    }

    #[test]
    fn unreadable_dates_beside_good_ones() {
        let q = parse_query("after:2026-11-01 before:abc");
        assert_eq!(q.after, Some(1_793_491_200)); // 2026-11-01T00:00:00Z
        assert_eq!(q.unreadable_dates, ["abc"]);
        // A repeated key: the good one sets it, and the bad one is still listed.
        let q = parse_query("before:abc before:2026-12-01");
        assert_eq!(q.before, Some(1_796_083_200)); // 2026-12-01T00:00:00Z
        assert_eq!(q.unreadable_dates, ["abc"]);
    }

    #[test]
    fn unreadable_dates_are_capped_cut_and_cleaned() {
        let q = parse_query("before:a after:b before:c after:d");
        assert_eq!(q.unreadable_dates, ["a", "b", "c"]);
        assert_eq!(q.words.len(), 4);
        let long = "x".repeat(1_000);
        let q = parse_query(&format!("before:{long}"));
        assert_eq!(q.unreadable_dates, ["x".repeat(40)]);
        // Bidi and other format characters go, so the note can't be reordered by the value.
        let q = parse_query("before:\"a\u{202E}b\u{200B}c\u{2066}\"");
        assert_eq!(q.unreadable_dates, ["abc"]);
        // And variation selectors (#1498).
        let q = parse_query("before:\"a\u{FE00}b\u{E0100}c\"");
        assert_eq!(q.unreadable_dates, ["abc"]);
        // Except an emoji's own (#1498 review).
        let q = parse_query("before:\"\u{2764}\u{FE0F}a\u{FE0F}\"");
        assert_eq!(q.unreadable_dates, ["\u{2764}\u{FE0F}a"]);
        // Nothing visible left: nothing to show.
        let q = parse_query("before:\u{202E}");
        assert!(q.unreadable_dates.is_empty());
    }
}
