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
pub fn colour_flags(keywords_json: &str) -> Vec<ColourLabel> {
    let Ok(keywords) = serde_json::from_str::<Vec<serde_json::Value>>(keywords_json) else {
        return Vec::new();
    };
    let mut found = [false; ColourLabel::ALL.len()];
    for keyword in keywords
        .iter()
        .take(MAX_KEYWORDS)
        .filter_map(serde_json::Value::as_str)
        .filter(|k| k.len() <= MAX_KEYWORD_LEN)
    {
        if let Some(label) = ColourLabel::from_keyword(keyword) {
            if let Some(i) = ColourLabel::ALL.iter().position(|l| *l == label) {
                if let Some(slot) = found.get_mut(i) {
                    *slot = true;
                }
            }
        }
    }
    ColourLabel::ALL
        .into_iter()
        .zip(found)
        .filter_map(|(label, on)| on.then_some(label))
        .collect()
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
        for bad in ["", "not json", "{\"a\":1}", "[1, null, {}]", "[\"$label1\""] {
            assert_eq!(colour_flags(bad), [], "{bad}");
        }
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
