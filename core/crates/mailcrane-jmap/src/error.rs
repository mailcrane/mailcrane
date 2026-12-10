//! JMAP errors. None of them carries a password, token or message content.

/// Why a JMAP call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JmapError {
    /// The URL isn't a usable `https:` URL.
    #[error("invalid URL")]
    InvalidUrl,
    /// The connection failed.
    #[error("network failure")]
    Network,
    /// The certificate didn't check out.
    #[error("TLS failure")]
    Tls,
    /// No answer in time.
    #[error("timed out")]
    Timeout,
    /// The server refused the credentials (HTTP 401).
    #[error("authentication failed")]
    Unauthorized,
    /// HTTP 401 on the session to a username and password, with a
    /// `WWW-Authenticate: Bearer` challenge (RFC 6750 §3): the server wants
    /// an API token, as Fastmail does (#1194).
    #[error("the server wants an API token")]
    TokenRequired,
    /// HTTP 401 on the session to a username and password, from a server
    /// whose challenges offer `Bearer` beside `Basic` (RFC 9110 §11.6.1):
    /// the password was refused, and an API token may still sign in
    /// (#1194).
    #[error("authentication failed; the server also takes API tokens")]
    BearerOffered,
    /// HTTP 403 on the session or an API request: the server knows the
    /// account but won't let it in (#766).
    #[error("the server refused this account")]
    Forbidden,
    /// HTTP 403 on one blob download (RFC 8620 §6.2), or on an upload while
    /// the API still works (§6.1): the server refused that file (#814).
    #[error("the server refused this file")]
    BlobForbidden,
    /// Any other unexpected HTTP status.
    #[error("HTTP status {0}")]
    Http(u16),
    /// The response is larger than allowed.
    #[error("response too large")]
    TooLarge,
    /// The response isn't the JSON we expect.
    #[error("malformed response")]
    Malformed,
    /// The server isn't a JMAP server, or offers no mail account.
    #[error("not a JMAP mail server")]
    NotJmap,
    /// A method call failed with this JMAP error type (RFC 8620 §3.6.2),
    /// such as `cannotCalculateChanges` or `invalidArguments`.
    #[error("method error: {0}")]
    Method(String),
}
