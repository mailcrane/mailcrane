//! Changing an account's sender name after setup (#1284): the name new
//! mail, drafts and mail reopened from the outbox carry in From.
//!
//! Mail already in the outbox, scheduled or waiting for Undo send, keeps the
//! name it was built with: it was built, and maybe signed, when it was
//! queued (#1284, lead's decision). Edit rebuilds it with the new name.

use super::setup::{name_has_invalid_characters, name_is_blank};
use mailcrane_store::{AccountId, Store};

/// The longest sender name kept, in characters.
pub const MAX_DISPLAY_NAME_CHARS: usize = 256;

/// Why a sender name wasn't saved. Nothing was changed in every case.
///
/// None of these carry the name, so they are safe to log.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DisplayNameError {
    /// A line break, tab or other control character, which would let the
    /// name break out of the From header, or a bidi override, embedding or
    /// isolate, or RLM or ALM in a name with no right-to-left letter, which
    /// would make From read differently for recipients (#1775). The same
    /// check as setup's.
    #[error("the name has control or bidi override characters")]
    InvalidCharacters,
    /// Longer than [`MAX_DISPLAY_NAME_CHARS`] once trimmed.
    #[error("the name is too long")]
    TooLong,
    /// The account doesn't exist.
    #[error("no such account")]
    NoSuchAccount,
    /// The local database failed.
    #[error("storage failure")]
    Storage,
}

/// The name as it would be stored: trimmed, or why it can't be. Empty is
/// allowed: From then carries the address alone. A name of only bidi marks
/// is stored empty too, as it would show as a blank name (#1775 review).
pub fn clean_display_name(name: &str) -> Result<&str, DisplayNameError> {
    let name = name.trim();
    if name_has_invalid_characters(name) {
        return Err(DisplayNameError::InvalidCharacters);
    }
    if name_is_blank(name) {
        return Ok("");
    }
    if name.chars().count() > MAX_DISPLAY_NAME_CHARS {
        return Err(DisplayNameError::TooLong);
    }
    Ok(name)
}

/// A stored name as it is shown and sent, the read-side twin of
/// [`clean_display_name`] (#1831): without what makes it read reordered
/// ([`mailcrane_mime::strip_name_reordering`]: bidi overrides, embeddings and
/// isolates, and RLM and ALM in a name with no right-to-left letter),
/// trimmed, and empty when nothing is left to show ([`name_is_blank`]). For
/// a name stored before #1775, and for a JMAP identity's name, which the
/// server sets. The FFI hands every account and identity name out through
/// it, and From uses it too, so a screen can't show what recipients don't
/// see. Nothing is written back: every read cleans it. A name stored before
/// the length limit is shown whole.
pub fn shown_display_name(stored: &str) -> String {
    let clean = mailcrane_mime::strip_name_reordering(stored);
    let clean = clean.trim();
    if name_is_blank(clean) {
        String::new()
    } else {
        clean.to_owned()
    }
}

/// Checks and saves account `id`'s sender name, returning it as stored.
pub fn set_display_name(
    store: &Store,
    id: AccountId,
    name: &str,
) -> Result<String, DisplayNameError> {
    let name = clean_display_name(name)?;
    let found = store
        .set_account_display_name(id, name)
        .map_err(|_| DisplayNameError::Storage)?;
    if found {
        Ok(name.to_owned())
    } else {
        Err(DisplayNameError::NoSuchAccount)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1831: the expected names are written from the rule by hand: U+202A
    /// to U+202E and U+2066 to U+2069 go, and RLM and ALM go when the name
    /// has no right-to-left letter.
    #[test]
    fn a_stored_name_is_shown_without_what_reorders_it() {
        let cases = [
            ("Ann \u{202E}moc", "Ann moc"),
            ("\u{202E}Ann", "Ann"),
            ("Ann\u{202C}", "Ann"),
            ("\u{2067}A\u{2066}B\u{2069}\u{2069}", "AB"),
            ("\u{202A}Ann \u{202B}Lee\u{202C}", "Ann Lee"),
            // RLM in a Latin name goes; in a Hebrew one it stays.
            ("Ann\u{200F}", "Ann"),
            ("Ann\u{061C} Lee", "Ann Lee"),
            (
                "\u{05E9}\u{05DC}\u{05D5}\u{05DD}\u{200F}",
                "\u{05E9}\u{05DC}\u{05D5}\u{05DD}\u{200F}",
            ),
            // White space left around a removed control is trimmed.
            (" \u{2066} Ann \u{2069} ", "Ann"),
            // Nothing visible left: no name.
            ("\u{202E}", ""),
            ("\u{200F}\u{2066}", ""),
            ("  ", ""),
            // Untouched: LRM, emoji with ZWJ.
            ("Ann\u{200E}", "Ann\u{200E}"),
            (
                "\u{1F469}\u{200D}\u{1F4BB} Ann",
                "\u{1F469}\u{200D}\u{1F4BB} Ann",
            ),
            ("Ann Example", "Ann Example"),
        ];
        for (stored, shown) in cases {
            assert_eq!(shown_display_name(stored), shown, "{stored:?}");
        }
        // Stored before the length limit: shown whole, not cut.
        let long = "a".repeat(MAX_DISPLAY_NAME_CHARS + 44);
        assert_eq!(shown_display_name(&format!("{long}\u{202E}")), long);
    }

    #[test]
    fn names_are_trimmed_and_spaces_only_is_empty() {
        assert_eq!(clean_display_name("  Ann Example "), Ok("Ann Example"));
        assert_eq!(clean_display_name("   "), Ok(""));
        assert_eq!(clean_display_name(""), Ok(""));
    }

    #[test]
    fn control_characters_are_refused_inside_the_name() {
        for bad in [
            "Ann\r\nBcc: x@example.net",
            "Ann\nB",
            "Ann\tB",
            "Ann\u{0}B",
            "A\u{7f}",
        ] {
            assert_eq!(
                clean_display_name(bad),
                Err(DisplayNameError::InvalidCharacters),
                "{bad:?}"
            );
        }
        // A trailing line break is only trimmed away, as the field would.
        assert_eq!(clean_display_name("Ann\n"), Ok("Ann"));
    }

    #[test]
    fn up_to_256_characters_fit() {
        // Characters, not bytes: 256 two-byte letters fit.
        let fits = "ë".repeat(MAX_DISPLAY_NAME_CHARS);
        assert_eq!(clean_display_name(&fits), Ok(fits.as_str()));
        let over = "a".repeat(MAX_DISPLAY_NAME_CHARS + 1);
        assert_eq!(clean_display_name(&over), Err(DisplayNameError::TooLong));
    }
}
