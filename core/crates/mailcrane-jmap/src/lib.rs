//! JMAP client (RFC 8620 core, RFC 8621 mail), M3-04: session discovery,
//! method calls, mailboxes, emails, actions and sending.
//!
//! Everything goes over HTTPS with the platform's certificate checks, which
//! can't be turned off; tests may add one extra trusted root. Responses are
//! size-limited and parsed into plain types; malformed JSON is an error,
//! never a panic.

#![forbid(unsafe_code)]

pub mod actions;
pub mod email;
mod error;
mod http;
pub mod mailbox;
// One copy of the public-suffix lists, shared with mailcrane-mime without a
// dependency on it (#1169, #1172).
#[path = "../../mailcrane-mime/src/org.rs"]
mod org;
// The bundled Public Suffix List, shared the same way (#1678).
#[path = "../../mailcrane-mime/src/psl.rs"]
mod psl;
// The invisible-character list, shared the same way (#2486).
#[path = "../../mailcrane-mime/src/invisible.rs"]
mod invisible;
// The rule for which joiners and selectors a word or an emoji needs, shared
// the same way (#2486 self-review); only part of it is used here. It reads
// `crate::invisible`, the module above, as it does in mailcrane-mime (#2506).
#[allow(dead_code)]
#[path = "../../mailcrane-mime/src/joiner.rs"]
mod joiner;
pub mod push;
pub mod request;
pub mod session;
pub mod submission;

pub use actions::{apply, EmailAction, SetOutcome};
pub use email::{
    download_blob, email_changes, email_state, email_state_of, get_emails,
    get_emails_and_not_found, get_text_bodies, get_text_bodies_capped_on, get_text_bodies_on,
    query_by_message_id, query_mailbox, query_mailbox_from, query_search, EmailChanges, EmailPage,
    EmailText, JmapAddress, JmapEmail, JmapSearch, Start, TextValue, MAX_SEARCH_TERMS,
    MAX_SEARCH_TERM_CHARS, TEXT_BATCH, TEXT_VALUE_MAX_BYTES, TEXT_VALUE_RETRY_BYTES,
};
pub use error::JmapError;
pub use http::{counting_reads, Auth, ClientConfig, JmapConn, ServerQuirk, MAX_RESPONSE_BYTES};
pub use mailbox::{
    create_mailbox, destroy_mailbox, get_mailboxes, update_mailbox, JmapMailbox, MailboxRole,
    MailboxSetError,
};
pub use push::{
    create_push_subscription, destroy_push_subscription, parse_push, refresh_push_subscription,
    verify_push_subscription, CreatedPush, PushKeys, PushObject,
};
pub use request::{
    call, parse_response, tree_cost, MethodCall, MethodResponse, MAX_CALL_RESPONSE_BYTES,
    MAX_MAILBOX_RESPONSE_BYTES, MAX_TREE_BYTES,
};
pub use session::{discover, url_has_userinfo, Session, MAX_SESSION_BYTES};
pub use submission::{
    get_identities, get_identity_list, identity_changes, import_call, import_email,
    parse_identity_list, parse_import, refresh_identities, send_message, upload, Identity,
    IdentityList, IdentityUpdate, ImportKeywords, Imported, Outgoing, Sent, CAP_SUBMISSION,
    MAX_IDENTITIES, MAX_SIGNATURE_CHARS, MAX_UPLOAD_BYTES, MAX_UPLOAD_RESPONSE_BYTES,
};

/// The name of this crate.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// The core capability (RFC 8620 §2).
pub const CAP_CORE: &str = "urn:ietf:params:jmap:core";
/// The mail capability (RFC 8621 §1.3.1).
pub const CAP_MAIL: &str = "urn:ietf:params:jmap:mail";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crate_name_matches() {
        assert_eq!(CRATE_NAME, "mailcrane-jmap");
    }
}
