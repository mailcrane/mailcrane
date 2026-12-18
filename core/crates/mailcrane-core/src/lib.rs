//! Accounts, sync scheduling and the public API of the Mailcrane engine.
//!
//! Changes reach the apps as [`events::CoreEvent`]s; the apps do not poll.

#![forbid(unsafe_code)]

pub mod account;
pub mod actions;
pub mod attachments;
pub mod calendar;
pub mod compose;
pub mod contacts;
pub mod drafts;
pub mod events;
#[cfg(feature = "fixtures")]
pub mod fixtures;
pub mod flags;
pub mod folder_admin;
pub mod folder_match;
pub mod links;
pub mod lookalike;
pub mod mdn;
pub mod notify;
pub mod oauth;
pub mod outbox;
pub mod pgp;
pub mod phishing;
pub mod rules;
pub mod sasl;
pub mod search;
pub mod secret_at_rest;
pub mod secrets;
pub mod smime;
pub mod snooze;
pub mod sync;
pub mod threading;
pub mod trusted_images;
pub mod unsubscribe;

/// The name of this crate.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// The version of the Mailcrane core.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// mailcrane-mime's form of a stored priority (#949): to build a message from stored fields.
pub(crate) fn mime_priority(p: mailcrane_store::Priority) -> mailcrane_mime::Priority {
    match p {
        mailcrane_store::Priority::High => mailcrane_mime::Priority::High,
        mailcrane_store::Priority::Normal => mailcrane_mime::Priority::Normal,
        mailcrane_store::Priority::Low => mailcrane_mime::Priority::Low,
    }
}

/// The store's form of a priority mailcrane-mime parsed (#264).
pub(crate) fn convert_priority(p: mailcrane_mime::Priority) -> mailcrane_store::Priority {
    match p {
        mailcrane_mime::Priority::High => mailcrane_store::Priority::High,
        mailcrane_mime::Priority::Normal => mailcrane_store::Priority::Normal,
        mailcrane_mime::Priority::Low => mailcrane_store::Priority::Low,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_matches_package() {
        assert_eq!(version(), env!("CARGO_PKG_VERSION"));
        assert!(!version().is_empty());
    }

    #[test]
    fn crate_name_matches() {
        assert_eq!(CRATE_NAME, "mailcrane-core");
    }
}
