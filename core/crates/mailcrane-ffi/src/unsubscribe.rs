//! One-tap unsubscribe for the apps (M4-10). The app shows the button when
//! `unsubscribe_options` returns something, asks the user to confirm with
//! the method it will use, and only then calls `one_click_unsubscribe`, or
//! opens compose with the `mailto` target, or opens the web page.

use mailcrane_core::unsubscribe::{self, OneClickOutcome, UnsubscribeError};
use mailcrane_store::{MessageId, Store};

/// Why unsubscribing failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum UnsubscribeFailure {
    /// One-click isn't offered for this message.
    #[error("one-click unsubscribe is not offered")]
    NotOffered,
    /// The sender's server refused, with this HTTP status: anything but a 2xx
    /// or a redirect [`OneClickResult::Redirected`] covers (RFC 9110 §15).
    #[error("the server answered {status}")]
    Refused {
        /// The HTTP status.
        status: u16,
    },
    /// No connection to the sender's server.
    #[error("network failure")]
    Network,
    /// The sender's server didn't answer in time.
    #[error("timed out")]
    Timeout,
    /// The sender's server's certificate wasn't trusted: nothing was sent.
    #[error("untrusted certificate")]
    Certificate,
    /// The message or its body isn't stored, or the database failed.
    #[error("storage failure")]
    Storage,
}

impl From<UnsubscribeError> for UnsubscribeFailure {
    fn from(error: UnsubscribeError) -> Self {
        match error {
            UnsubscribeError::NotOffered => Self::NotOffered,
            UnsubscribeError::Refused(status) => Self::Refused { status },
            UnsubscribeError::Timeout => Self::Timeout,
            UnsubscribeError::Network => Self::Network,
            UnsubscribeError::Tls => Self::Certificate,
            UnsubscribeError::UnknownMessage | UnsubscribeError::Store(_) => Self::Storage,
        }
    }
}

/// How the sender's server took a one-click request it didn't refuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum OneClickResult {
    /// A 2xx: the sender confirmed it.
    Confirmed,
    /// A redirect (301, 302, 303, 307 or 308): the request reached the sender
    /// but isn't known to have worked. The redirect wasn't followed.
    Redirected,
}

impl From<OneClickOutcome> for OneClickResult {
    fn from(outcome: OneClickOutcome) -> Self {
        match outcome {
            OneClickOutcome::Confirmed => Self::Confirmed,
            OneClickOutcome::Redirected(_) => Self::Redirected,
        }
    }
}

/// An email to prepare for unsubscribing. The user sends it.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UnsubscribeMailto {
    pub address: String,
    pub subject: Option<String>,
    pub body: Option<String>,
}

/// How a message can be unsubscribed from, best first.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct UnsubscribeInfo {
    /// The sender's address, for "Unsubscribe from …?"; `""` for one that
    /// claims another organisation by itself (#2672 review): the app then
    /// names no sender.
    pub sender: String,
    /// One-click is possible (the sender asks for it and the message is
    /// authenticated).
    pub one_click: bool,
    /// An email to prepare, if offered.
    pub mailto: Option<UnsubscribeMailto>,
    /// A web page to open after the user confirms, if offered.
    pub web_url: Option<String>,
}

/// The message's unsubscribe options, or `None` (none offered, or the body
/// isn't downloaded). Reads only the database.
#[uniffi::export]
pub fn unsubscribe_options(
    db_path: String,
    message_id: i64,
) -> Result<Option<UnsubscribeInfo>, UnsubscribeFailure> {
    let store = Store::open(&db_path).map_err(|_| UnsubscribeFailure::Storage)?;
    let options = unsubscribe::unsubscribe_options(&store, MessageId(message_id))?;
    Ok(options.map(|o| UnsubscribeInfo {
        sender: crate::sender::shown_sender_addr(&o.sender),
        one_click: o.one_click.is_some(),
        mailto: o.mailto.map(|m| UnsubscribeMailto {
            address: m.address,
            subject: m.subject,
            body: m.body,
        }),
        web_url: o.web,
    }))
}

/// Sends the one-click unsubscribe request (RFC 8058) for the message.
/// Call only after the user confirmed. Blocking, at most about 15 seconds.
#[uniffi::export]
pub fn one_click_unsubscribe(
    db_path: String,
    message_id: i64,
) -> Result<OneClickResult, UnsubscribeFailure> {
    // Never on the caller's stack (#462).
    crate::worker::on_job_thread(|| {
        let store = Store::open(&db_path).map_err(|_| UnsubscribeFailure::Storage)?;
        let runtime = crate::sync::runtime().map_err(|_| UnsubscribeFailure::Network)?;
        let outcome = runtime.block_on(unsubscribe::one_click_unsubscribe(
            &store,
            MessageId(message_id),
            &[],
        ))?;
        Ok(outcome.into())
    })
    .unwrap_or(Err(UnsubscribeFailure::Network))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::StoreError;

    #[test]
    fn errors_map() {
        assert_eq!(
            UnsubscribeFailure::from(UnsubscribeError::Refused(302)),
            UnsubscribeFailure::Refused { status: 302 }
        );
        assert_eq!(
            UnsubscribeFailure::from(UnsubscribeError::Tls),
            UnsubscribeFailure::Certificate
        );
        assert_eq!(
            UnsubscribeFailure::from(UnsubscribeError::Timeout),
            UnsubscribeFailure::Timeout
        );
        assert_eq!(
            UnsubscribeFailure::from(UnsubscribeError::Network),
            UnsubscribeFailure::Network
        );
        assert_eq!(
            OneClickResult::from(OneClickOutcome::Redirected(303)),
            OneClickResult::Redirected
        );
        assert_eq!(
            OneClickResult::from(OneClickOutcome::Confirmed),
            OneClickResult::Confirmed
        );
        assert_eq!(
            UnsubscribeFailure::from(UnsubscribeError::Store(StoreError::Invalid { field: "x" })),
            UnsubscribeFailure::Storage
        );
    }

    /// #2672 review: the dialog names no sender whose address claims
    /// another organisation by itself; an ordinary one still shows.
    #[test]
    fn an_address_claiming_a_domain_by_itself_names_no_sender() {
        use crate::messages::tests::{setup, with_body};
        let (_dir, path, folder) = setup();
        let senders = [
            ("<yourbank.example>", ""),
            ("<security@yourbank.example@attacker.example>", ""),
            ("<news@example.net>", "news@example.net"),
        ];
        for (uid, (from, want)) in (1..).zip(senders) {
            let raw = format!(
                "From: Your Bank {from}\r\nTo: a@example.org\r\nSubject: News\r\n\
                 List-Unsubscribe: <mailto:leave@example.net>\r\n\r\nHello\r\n"
            );
            let id = with_body(&path, folder, uid, raw.as_bytes());
            let info = unsubscribe_options(path.clone(), id)
                .expect("options")
                .expect("offered");
            assert_eq!(info.sender, want, "{from}");
        }
    }

    #[test]
    fn a_missing_database_is_a_storage_error() {
        let dir = std::env::temp_dir().join("mailcrane-ffi-unsub-missing");
        let path = dir
            .join("nested")
            .join("m.db")
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            unsubscribe_options(path.clone(), 1),
            Err(UnsubscribeFailure::Storage)
        );
        assert_eq!(
            one_click_unsubscribe(path, 1),
            Err(UnsubscribeFailure::Storage)
        );
    }
}
