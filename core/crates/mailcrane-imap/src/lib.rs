//! IMAP client: connecting over TLS, logging in, listing folders, syncing
//! and waiting for changes with IDLE.
//!
//! Connections always use TLS: implicit TLS (RFC 8314, port 993) or
//! STARTTLS (RFC 9051 §6.2.1, port 143). There is no plain-text mode and no
//! way to skip certificate checks, and credentials are only sent after TLS
//! is up. Every response is read within size limits and time limits, so a
//! hostile server gets an error, never a panic or a hang.
//!
//! ```no_run
//! # async fn run(store: &mailcrane_store::Store, account: mailcrane_store::AccountId)
//! #     -> Result<(), mailcrane_imap::ImapError> {
//! use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
//!
//! let config = ImapConfig::new("imap.example.org", 993, ImapSecurity::ImplicitTls);
//! let mut session = Session::connect(&config, "alice@example.org", &Secret::new("pw")).await?;
//! let folders = session.list_folders().await?;
//! save_folders(store, account, &folders)?;
//! session.logout().await;
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]

mod alert;
mod append;
mod b64;
mod command;
mod condstore;
mod connection;
mod error;
mod fetch;
#[cfg(test)]
mod hostile_tests;
mod idle;
pub mod mutf7;
pub mod parser;
#[cfg(test)]
mod poison_tests;
mod quirks;
mod roles;
mod session;
mod store_cmds;
mod tls;

pub use alert::{LoginFailure, ServerAlert};
pub use append::{imap_date_time, AppendError, AppendFlags, AppendOptions, SearchKey};
pub use condstore::{
    uid_run_sets, FetchedFlags, FlagUpdate, QresyncParams, QresyncSelect, UID_SET_BYTES,
};
pub use error::ImapError;
pub use fetch::{
    parse_internal_date, FetchedHeaders, PartText, SelectInfo, UidScan, MAX_UID_WINDOWS,
    PREFETCH_MAX_OCTETS, SEARCH_WINDOW, TEXT_PART_MAX_OCTETS,
};
pub use idle::IdleOutcome;
pub use parser::{
    parse_response, Envelope, EnvelopeAddress, FetchData, Limits, RawAttachmentName, TextLocation,
    TextPart, HEADER_PARSER_REVISION, MAX_ATTACHMENT_KEY_BYTES, MAX_ATTACHMENT_NAMES,
    MAX_ATTACHMENT_NAME_BYTES, MAX_ATTACHMENT_NAME_PARAMS, MAX_ATTACHMENT_PARAMS,
};
pub use quirks::{detect as detect_quirks, FolderCommandError, ServerQuirk};
pub use session::{
    earlier_run_ended, save_folder_list, save_folders, session_ended, FolderList, ImapConfig,
    ImapFolder, ImapSecurity, SavedFolders, SearchAnswer, Session, MAX_COMMAND_ITEMS,
    MAX_COMMAND_RESPONSES, SERVER_AUTOLOGOUT,
};
pub use store_cmds::{ChangeError, CopyUids, SystemFlag};

use std::fmt;

/// How to log in: a password (`AUTHENTICATE PLAIN` or `LOGIN`), or an OAuth
/// access token with Google's XOAUTH2 (M3-02). `Debug` never shows either.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ImapAuth {
    Password(Secret),
    XOAuth2(Secret),
}

/// A password or token. Never shown in `Debug` output, and wiped from
/// memory when dropped (#521). `Clone` stays: the connection pool keeps the
/// login to reconnect with, and each copy is wiped on drop too.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(zeroize::Zeroizing<String>);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(zeroize::Zeroizing::new(value.into()))
    }

    pub(crate) fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// The name of this crate.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_never_shows_in_debug() {
        let secret = Secret::new("hunter2-example");
        assert_eq!(format!("{secret:?}"), "Secret(***)");
        let auth = ImapAuth::Password(Secret::new("hunter2-example"));
        assert!(!format!("{auth:?}").contains("hunter2"));
    }

    #[test]
    fn crate_name_matches() {
        assert_eq!(CRATE_NAME, "mailcrane-imap");
    }

    #[test]
    fn secret_is_hidden_in_debug() {
        assert_eq!(format!("{:?}", Secret::new("hunter2")), "Secret(***)");
    }
}
