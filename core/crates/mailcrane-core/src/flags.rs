//! Colour flags (#262): Thunderbird's tag keywords `$label1` to `$label5`
//! (Important, Work, Personal, To do, Later), read from a message's stored
//! keywords. Separate from the star (`\Flagged`). See the ADR in
//! `docs/decisions` (colour flags).
//!
//! Keywords come from the account's own server, which any client or filter
//! with access can set, so they're bounded here: at most [`MAX_KEYWORDS`]
//! keywords of at most [`MAX_KEYWORD_LEN`] bytes are looked at, case is
//! ignored, duplicates count once, and unreadable JSON is no keywords, never
//! an error. They're only ever shown, never acted on.

pub use mailcrane_store::ColourLabel;

/// How many keywords of one message are looked at.
pub const MAX_KEYWORDS: usize = 256;
/// The longest keyword looked at, in bytes; longer ones are skipped.
pub const MAX_KEYWORD_LEN: usize = 256;

/// The colour flags in `keywords_json` (a JSON array of keyword strings, as
/// sync stores it), in [`ColourLabel::ALL`]'s order, each once.
///
/// Read with a small scanner, not a full parse, so a hostile list costs no
/// more than its first [`MAX_KEYWORDS`] elements (#904 review): nothing is
/// allocated, strings over [`MAX_KEYWORD_LEN`] bytes are skipped, and
/// anything that isn't a well-formed array up to that point is no keywords.
pub fn colour_flags(keywords_json: &str) -> Vec<ColourLabel> {
    let found = scan(keywords_json.as_bytes()).unwrap_or_default();
    ColourLabel::ALL
        .into_iter()
        .zip(found)
        .filter_map(|(label, on)| on.then_some(label))
        .collect()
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

/// Whether the message has `label`: on the server, or kept on this device
/// only where the server couldn't store it (#262 part A2).
pub fn header_has(header: &mailcrane_store::MessageHeader, label: ColourLabel) -> bool {
    has_colour_flag(&header.details.keywords_json, label)
        || has_colour_flag(&header.local_keywords_json, label)
}

/// Whether `keywords_json` holds `label`'s keyword.
pub fn has_colour_flag(keywords_json: &str, label: ColourLabel) -> bool {
    colour_flags(keywords_json).contains(&label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_read_ignoring_case_and_once_each() {
        assert_eq!(
            colour_flags(r#"["$label4","$Junk","$LABEL2","$label2","\\Seen"]"#),
            [ColourLabel::Work, ColourLabel::ToDo]
        );
        assert_eq!(colour_flags("[]"), []);
    }

    #[test]
    fn other_keywords_are_not_labels() {
        assert_eq!(
            colour_flags(r#"["$label6","$label","label2","$snoozed-until-1800000000"]"#),
            []
        );
    }

    #[test]
    fn hostile_keywords_are_bounded_and_never_panic() {
        // Not JSON, not an array, not strings: no labels.
        for bad in [
            "",
            "not json",
            "{\"a\":1}",
            "[1, null, {}]",
            "[\"$label1\"",
            "[\"$label1\" x]",
        ] {
            assert_eq!(colour_flags(bad), [], "{bad}");
        }
        // Other elements around a label don't hide it.
        assert_eq!(
            colour_flags(r#"[1, {"a": ["]"]}, null, "$label3"]"#),
            [ColourLabel::Personal]
        );
        // Thousands of keywords: only the first MAX_KEYWORDS are looked at.
        let mut many: Vec<String> = (0..10_000).map(|i| format!("\"k{i}\"")).collect();
        many.push("\"$label1\"".into());
        assert_eq!(colour_flags(&format!("[{}]", many.join(","))), []);
        // An oversized keyword is skipped.
        let long = format!("[\"$label1{}\"]", "x".repeat(10_000));
        assert_eq!(colour_flags(&long), []);
        assert!(has_colour_flag(r#"["$label5"]"#, ColourLabel::Later));
    }
}
