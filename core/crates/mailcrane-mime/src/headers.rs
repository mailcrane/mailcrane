//! Cleaning of header values and address lists.

use crate::model::Address;
use mail_parser::AddressList;

/// The priority a message's headers give (#264). `X-Priority` counts first
/// (the most widely written, as `1 (Highest)` or a bare digit), then
/// `Importance`, then `Priority`; a value that doesn't parse is skipped, and
/// none at all is normal.
pub fn priority(
    x_priority: Option<&str>,
    importance: Option<&str>,
    priority: Option<&str>,
) -> crate::Priority {
    use crate::Priority::{High, Low, Normal};
    let x = x_priority.and_then(|v| {
        // The leading number, then nothing or a comment: `1`, `1 (Highest)`, `2 (High)`.
        // `10`, `1x` or `5000` aren't on the scale.
        let v = v.trim();
        let digits = v.bytes().take_while(u8::is_ascii_digit).count();
        let rest = v.get(digits..)?;
        if !(rest.is_empty() || rest.starts_with([' ', '\t', '('])) {
            return None;
        }
        match v.get(..digits)? {
            "1" | "2" => Some(High),
            "3" => Some(Normal),
            "4" | "5" => Some(Low),
            _ => None,
        }
    });
    let word = |v: Option<&str>, high: &str, low: &str| {
        let v = v?.trim();
        if v.eq_ignore_ascii_case(high) {
            Some(High)
        } else if v.eq_ignore_ascii_case(low) {
            Some(Low)
        } else if v.eq_ignore_ascii_case("normal") {
            Some(Normal)
        } else {
            None
        }
    };
    x.or_else(|| word(importance, "high", "low"))
        .or_else(|| word(priority, "urgent", "non-urgent"))
        .unwrap_or(Normal)
}

/// Removes CR, LF and NUL, so a value can't smuggle in a new header line
/// (AGENTS.md §4.6).
pub fn clean(value: &str) -> String {
    value
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0'))
        .collect()
}

/// [`clean`], and `None` if nothing is left.
pub fn clean_opt(value: Option<&str>) -> Option<String> {
    value.map(clean).filter(|v| !v.trim().is_empty())
}

/// Cleaned list of ids (Message-ID style).
pub fn clean_list<'a>(items: impl Iterator<Item = &'a str>) -> Vec<String> {
    items.map(clean).filter(|v| !v.trim().is_empty()).collect()
}

/// Flattens an address list (groups included) into cleaned addresses.
/// Entries without an address are dropped.
pub fn addresses(list: Option<AddressList<'_>>) -> Vec<Address> {
    let Some(list) = list else {
        return Vec::new();
    };
    list.mailboxes()
        .filter_map(|mailbox| {
            let email = clean(mailbox.address()?);
            if email.trim().is_empty() {
                return None;
            }
            Some(Address {
                name: clean_opt(mailbox.name()),
                email,
            })
        })
        .collect()
}

/// A raw header value as cleaned text.
pub fn raw_value(bytes: &[u8]) -> Option<String> {
    clean_opt(Some(&String::from_utf8_lossy(bytes))).map(|v| v.trim().to_owned())
}
