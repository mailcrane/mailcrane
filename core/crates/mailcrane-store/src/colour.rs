//! Colour flags in a stored keyword list (#262): which of Thunderbird's
//! `$label1`..`$label5` a `keywords_json` array holds. The one scanner (#1059),
//! used by the row dots (`mailcrane_core::flags::colour_flags`) and, as the SQL
//! function `colour_mask`, by the `label:` search, so the two always agree.
//!
//! Keywords come from the account's own server, which any client or filter
//! with access can set, so they're bounded: at most [`MAX_KEYWORDS`] keywords
//! of at most [`MAX_KEYWORD_LEN`] bytes are looked at, case is ignored,
//! duplicates count once, an escaped string is never a label, and unreadable
//! JSON is no keywords, never an error.

use crate::ColourLabel;

/// How many keywords of one message are looked at.
pub const MAX_KEYWORDS: usize = 256;
/// The longest keyword looked at, in bytes; longer ones are skipped.
pub const MAX_KEYWORD_LEN: usize = 256;

/// The colour flags in `keywords_json` as a bit mask: bit `i` is
/// [`ColourLabel::ALL`]`[i]`. Read with a small scanner, not a full parse, so a
/// hostile list costs no more than its first [`MAX_KEYWORDS`] elements (#904
/// review): nothing is allocated, strings over [`MAX_KEYWORD_LEN`] bytes are
/// skipped, and anything that isn't a well-formed array up to that point is no
/// keywords.
pub fn colour_mask(keywords_json: &[u8]) -> u8 {
    scan(keywords_json)
        .unwrap_or_default()
        .iter()
        .enumerate()
        .filter(|(_, on)| **on)
        .fold(0, |mask, (i, _)| mask | (1 << i))
}

/// The bit of `label` in [`colour_mask`].
pub fn colour_bit(label: ColourLabel) -> u8 {
    ColourLabel::ALL
        .iter()
        .position(|l| *l == label)
        .map_or(0, |i| 1 << i)
}

/// Registers `colour_mask(text)` on `conn` (#1059): the same scanner, for SQL.
pub(crate) fn register(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    use rusqlite::functions::FunctionFlags;
    use rusqlite::types::ValueRef;
    conn.create_scalar_function(
        "colour_mask",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let mask = match ctx.get_raw(0) {
                ValueRef::Text(text) => colour_mask(text),
                _ => 0,
            };
            Ok(i64::from(mask))
        },
    )
}

/// Registers `shown_name(text)` on `conn` (#2629): an account name as the app
/// shows it ([`mailcrane_mime::shown_name`]), so the local search's `account:`
/// matches what the user reads. A value that is not text is an empty name.
pub(crate) fn register_shown_name(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    use rusqlite::functions::FunctionFlags;
    use rusqlite::types::ValueRef;
    conn.create_scalar_function(
        "shown_name",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            Ok(match ctx.get_raw(0) {
                ValueRef::Text(text) => mailcrane_mime::shown_name(&String::from_utf8_lossy(text)),
                _ => String::new(),
            })
        },
    )
}

/// Which of [`ColourLabel::ALL`] the array holds; `None` if malformed.
fn scan(bytes: &[u8]) -> Option<[bool; 5]> {
    let mut found = [false; 5];
    let mut i = skip_ws(bytes, 0);
    if bytes.get(i) != Some(&b'[') {
        return None;
    }
    i = skip_ws(bytes, i.checked_add(1)?);
    if bytes.get(i) == Some(&b']') {
        return Some(found);
    }
    for _ in 0..MAX_KEYWORDS {
        i = skip_ws(bytes, i);
        if bytes.get(i) == Some(&b'"') {
            let start = i.checked_add(1)?;
            let (end, plain) = string_end(bytes, start)?;
            let text = bytes.get(start..end)?;
            // A label is a short, unescaped atom; anything else isn't one.
            if plain && text.len() <= MAX_KEYWORD_LEN {
                if let Some(label) = std::str::from_utf8(text)
                    .ok()
                    .and_then(ColourLabel::from_keyword)
                {
                    let at = ColourLabel::ALL.iter().position(|l| *l == label)?;
                    *found.get_mut(at)? = true;
                }
            }
            i = end.checked_add(1)?;
        } else {
            i = skip_value(bytes, i)?;
        }
        i = skip_ws(bytes, i);
        match bytes.get(i) {
            Some(b',') => i = i.checked_add(1)?,
            Some(b']') => return Some(found),
            _ => return None,
        }
    }
    // The rest isn't looked at.
    Some(found)
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i = i.saturating_add(1);
    }
    i
}

/// The index of the closing quote of a string whose text starts at `i`, and
/// whether it had no escapes.
fn string_end(bytes: &[u8], mut i: usize) -> Option<(usize, bool)> {
    let mut plain = true;
    loop {
        match bytes.get(i)? {
            b'"' => return Some((i, plain)),
            b'\\' => {
                plain = false;
                i = i.checked_add(2)?;
            }
            _ => i = i.checked_add(1)?,
        }
    }
}

/// Past a non-string array element (a number, `null`, an object or array),
/// up to the `,` or `]` that ends it.
fn skip_value(bytes: &[u8], mut i: usize) -> Option<usize> {
    let mut depth = 0usize;
    loop {
        match bytes.get(i)? {
            b'"' => i = string_end(bytes, i.checked_add(1)?)?.0,
            b'[' | b'{' => depth = depth.checked_add(1)?,
            b']' | b'}' if depth > 0 => depth -= 1,
            b',' | b']' if depth == 0 => return Some(i),
            _ => {}
        }
        i = i.checked_add(1)?;
    }
}
