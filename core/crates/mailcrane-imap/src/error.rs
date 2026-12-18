//! Errors from talking to an IMAP server.
//!
//! The messages are safe to log: they never include server text, which can
//! echo credentials back, or anything the user typed.

use mailcrane_store::StoreError;

/// What went wrong while talking to an IMAP server.
#[derive(Debug, thiserror::Error)]
pub enum ImapError {
    /// A host name or credential contains characters that are not allowed.
    /// Nothing was sent.
    #[error("invalid host name or credential")]
    InvalidInput,
    /// The server could not be reached.
    #[error("cannot connect to the IMAP server")]
    CannotConnect,
    /// The TLS handshake failed, including an untrusted certificate.
    #[error("TLS failure")]
    TlsFailure,
    /// STARTTLS was required but the server does not offer it, or refused
    /// it. Nothing else was sent in clear text.
    #[error("the server does not offer STARTTLS")]
    StartTlsNotOffered,
    /// The server advertises `LOGINDISABLED` even over TLS (RFC 9051 §7.2.2),
    /// and offers no mechanism we support.
    #[error("the server does not allow login")]
    LoginDisabled,
    /// The server refused the credentials explicitly: `[AUTHENTICATIONFAILED]`
    /// or `[EXPIRED]` (RFC 5530 §3).
    #[error("authentication failed")]
    AuthFailed,
    /// The login was refused with no response code (a wrong password, or a
    /// server hiccup: one alone proves nothing, #766), or there was no usable
    /// mechanism for a token.
    #[error("login refused")]
    AuthRejected,
    /// The login was refused as `[UNAVAILABLE]` (RFC 5530 §3): a temporary
    /// condition on the server, not the credentials.
    #[error("login temporarily unavailable")]
    LoginUnavailable,
    /// The server accepted who we are but won't let this account in:
    /// `[AUTHORIZATIONFAILED]` or `[CONTACTADMIN]` (RFC 5530 §3). A new
    /// password won't help; the provider has to.
    #[error("the account isn't allowed to log in")]
    AccountRefused,
    /// The server answered a command with `NO` or `BAD`.
    #[error("the server refused the command")]
    CommandFailed,
    /// The server said `BYE` and is closing the connection.
    #[error("the server closed the session")]
    ServerBye,
    /// The connection closed before a complete response arrived.
    #[error("the connection closed unexpectedly")]
    ConnectionClosed,
    /// The server sent something that is not valid IMAP.
    #[error("malformed response from the server")]
    Protocol,
    /// A response line is longer than the limit.
    #[error("response line too long")]
    LineTooLong,
    /// A literal or a whole response is larger than the limit.
    #[error("response too large")]
    ResponseTooLarge,
    /// The server answered a `FETCH` for the message without its body
    /// (`BODY[] NIL`, no `BODY[]` item, or only a partial `BODY[]<n>` from
    /// a non-zero origin, which the parser reads past, #2278): the message
    /// is there, its body wasn't sent. Worth asking again later; the
    /// connection is fine (#2466).
    #[error("the server sent no body for the message")]
    NoBody,
    /// A step took longer than its time limit.
    #[error("timed out")]
    Timeout,
    /// Saving to the store failed. Nothing was saved.
    #[error("store error: {0}")]
    Store(#[from] StoreError),
}

impl ImapError {
    /// The variant's name, e.g. `"CommandFailed"`. Safe to log: a fixed
    /// string that never carries server text or store details.
    pub fn name(&self) -> &'static str {
        match self {
            ImapError::InvalidInput => "InvalidInput",
            ImapError::CannotConnect => "CannotConnect",
            ImapError::TlsFailure => "TlsFailure",
            ImapError::StartTlsNotOffered => "StartTlsNotOffered",
            ImapError::LoginDisabled => "LoginDisabled",
            ImapError::AuthFailed => "AuthFailed",
            ImapError::AuthRejected => "AuthRejected",
            ImapError::LoginUnavailable => "LoginUnavailable",
            ImapError::AccountRefused => "AccountRefused",
            ImapError::CommandFailed => "CommandFailed",
            ImapError::ServerBye => "ServerBye",
            ImapError::ConnectionClosed => "ConnectionClosed",
            ImapError::Protocol => "Protocol",
            ImapError::LineTooLong => "LineTooLong",
            ImapError::ResponseTooLarge => "ResponseTooLarge",
            ImapError::NoBody => "NoBody",
            ImapError::Timeout => "Timeout",
            ImapError::Store(_) => "Store",
        }
    }
}
