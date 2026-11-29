//! A server's `[ALERT]` text (RFC 9051 §7.1), kept beside a refused login so
//! setup can show it (#885). `ImapError` stays free of server text.

use std::fmt;

/// The text of an `[ALERT]` the server sent with a refused login. It's
/// server-written and unsanitised: the core cleans it before it's shown, and
/// nothing may decide anything on it (rule 96).
///
/// There's no `Display`, and `Debug` prints only its length, so an accidental
/// `{:?}` in a log line or panic message can't leak it. The one accessor,
/// [`ServerAlert::for_display`], is named to stand out in review.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerAlert(String);

impl ServerAlert {
    pub(crate) fn new(text: String) -> Self {
        Self(text)
    }

    /// The raw text, to sanitise and show to the user. Never log it.
    pub fn for_display(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ServerAlert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ServerAlert({} chars)", self.0.chars().count())
    }
}

/// A login that didn't succeed: why, and the server's `[ALERT]` if it sent
/// one during the login exchange (the last one, if several).
#[derive(Debug)]
pub struct LoginFailure {
    pub error: crate::ImapError,
    pub alert: Option<ServerAlert>,
}

impl From<crate::ImapError> for LoginFailure {
    fn from(error: crate::ImapError) -> Self {
        Self { error, alert: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_shows_the_text() {
        let alert = ServerAlert::new("Your password expired, sign in at evil.example".into());
        let shown = format!("{alert:?}");
        assert!(!shown.contains("evil"), "{shown}");
        assert_eq!(shown, "ServerAlert(46 chars)");
        let failure = LoginFailure {
            error: crate::ImapError::AuthRejected,
            alert: Some(alert),
        };
        assert!(!format!("{failure:?}").contains("evil"));
    }
}
