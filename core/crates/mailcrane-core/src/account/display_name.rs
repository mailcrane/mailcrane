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
