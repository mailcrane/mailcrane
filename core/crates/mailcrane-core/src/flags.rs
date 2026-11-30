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

pub use mailcrane_store::{MAX_KEYWORDS, MAX_KEYWORD_LEN};

/// The colour flags in `keywords_json` (a JSON array of keyword strings, as
/// sync stores it), in [`ColourLabel::ALL`]'s order, each once.
///
/// Read by the store's scanner ([`mailcrane_store::colour_mask`]), bounded to
/// the first [`MAX_KEYWORDS`] elements (#904 review): strings over
/// [`MAX_KEYWORD_LEN`] bytes and escaped strings are skipped, and anything that
/// isn't a well-formed array up to that point is no keywords.
pub fn colour_flags(keywords_json: &str) -> Vec<ColourLabel> {
    // The store's scanner, the same one the `label:` search runs in SQL (#1059).
    let mask = mailcrane_store::colour_mask(keywords_json.as_bytes());
    ColourLabel::ALL
        .into_iter()
        .filter(|label| mask & mailcrane_store::colour_bit(*label) != 0)
        .collect()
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
