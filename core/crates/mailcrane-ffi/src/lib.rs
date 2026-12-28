//! The only API the apps see; the UniFFI boundary.

// `deny`, not `forbid`: UniFFI's generated scaffolding contains `unsafe` code
// and allows it locally, which `forbid` would reject. `deny` still rejects any
// `unsafe` in hand-written code here.
#![deny(unsafe_code)]

uniffi::setup_scaffolding!();

pub mod account;
pub mod account_details;
#[cfg(test)]
mod accounts_tests;
pub mod actions;
#[cfg(target_os = "android")]
mod android_tls;
pub mod attachments;
pub mod autoconfig;
pub mod autocrypt;
pub mod blocked;
pub mod calendar;
pub mod compose;
pub mod contacts;
pub mod crypto_status;
pub mod drafts;
#[cfg(feature = "debug-fixtures")]
pub mod fixtures;
pub mod folders;
pub mod identities;
pub mod import;
pub mod key_wrap;
pub mod links;
pub mod logging;
pub mod messages;
pub mod oauth;
pub mod opened_cache;
pub mod outbox;
pub mod pgp_keys;
pub mod receipts;
pub mod rules;
pub mod search;
pub mod secrets;
mod sender;
pub mod settings;
pub mod share_print;
pub mod smime_certs;
pub mod smime_keys;
pub mod snooze;
pub mod store_check;
pub mod templates;
// `build.rs` reads the role names with this; compiled here for its tests.
#[cfg(test)]
mod strings_reader;
pub mod sync;
pub mod threads;
pub mod trusted_images;
pub mod unsubscribe;
pub mod widget;
mod worker;

/// The name of this crate.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// A greeting from the core; proves the Rust to FFI to app chain works.
#[uniffi::export]
pub fn hello() -> String {
    format!("Hello from Mailcrane core {}", mailcrane_core::version())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_matches() {
        assert_eq!(CRATE_NAME, "mailcrane-ffi");
    }

    #[test]
    fn hello_includes_core_version() {
        assert_eq!(
            hello(),
            format!("Hello from Mailcrane core {}", mailcrane_core::version())
        );
    }
}
