//! One-tap unsubscribe (M4-10).
//!
//! [`unsubscribe_options`] reads a downloaded message's `List-Unsubscribe`
//! header. One-click (RFC 8058) is offered only when the sender asks for it
//! with an `https:` URI **and** the `Authentication-Results` header the
//! user's own provider added (the topmost one whose authserv-id belongs to
//! the same organisation as the `by` host of the topmost `Received`
//! header) shows `dkim=pass` for a domain aligned with the From domain, and
//! that domain's `DKIM-Signature` covers both `List-Unsubscribe` and
//! `List-Unsubscribe-Post` (RFC 8058 §4, #3185); otherwise the app falls back
//! to a prepared email or the sender's web page. Nothing is sent without the user
//! confirming: [`one_click_unsubscribe`] is only called after that, and the
//! `mailto:` and web fallbacks are carried out by the user in the app.

mod http;

pub use mailcrane_mime::unsubscribe::MailtoTarget;

use mailcrane_mime::parse_message;
use mailcrane_mime::unsubscribe::{
    dkim_aligned, dkim_pass_domains, dkim_signs, parse_list_unsubscribe_with,
};
use mailcrane_store::{MessageId, Store, StoreError};

/// Why unsubscribing didn't work.
#[derive(Debug, thiserror::Error)]
pub enum UnsubscribeError {
    /// One-click isn't offered for this message (any more).
    #[error("one-click unsubscribe is not offered")]
    NotOffered,
    /// The message or its body isn't stored.
    #[error("unknown message")]
    UnknownMessage,
    /// The sender's server answered with this status: anything but a 2xx or
    /// one of the redirects [`OneClickOutcome::Redirected`] names, 300 and
    /// 304 included (RFC 9110 §15).
    #[error("the server answered {0}")]
    Refused(u16),
    /// No answer in 15 seconds.
    #[error("timed out")]
    Timeout,
    /// The connection failed.
    #[error("network failure")]
    Network,
    /// The certificate didn't check out.
    #[error("TLS failure")]
    Tls,
    /// The local database failed.
    #[error("store error: {0}")]
    Store(#[from] StoreError),
}

/// How the sender's server took a one-click request it didn't refuse
/// (RFC 8058, with the status classes of RFC 9110 §15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OneClickOutcome {
    /// A 2xx (RFC 9110 §15.3): the sender confirmed it.
    Confirmed,
    /// A redirect, 301, 302, 303, 307 or 308 (RFC 9110 §15.4), with its
    /// status: the request reached the sender, which answered by pointing
    /// elsewhere, so it isn't known to have worked. The redirect is never
    /// followed and its `Location` never read (M4-10, decision 0006).
    Redirected(u16),
}

/// What the message offers, best first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnsubscribeOptions {
    /// The sender's address, for "Unsubscribe from …?".
    pub sender: String,
    /// The `https:` URI to post to, when one-click is offered and the
    /// message is authenticated.
    pub one_click: Option<String>,
    /// An email to prepare (never sent without the user).
    pub mailto: Option<MailtoTarget>,
    /// A page to open in the browser after the user confirms.
    pub web: Option<String>,
}

impl UnsubscribeOptions {
    /// Whether there is anything to offer.
    pub fn is_empty(&self) -> bool {
        self.one_click.is_none() && self.mailto.is_none() && self.web.is_none()
    }
}

/// The unsubscribe options of a downloaded message, or `None` if it has
/// none (or its body isn't downloaded yet).
pub fn unsubscribe_options(
    store: &Store,
    message: MessageId,
) -> Result<Option<UnsubscribeOptions>, UnsubscribeError> {
    let Some(raw) = store.get_body(message)? else {
        return Ok(None);
    };
    let provider_id = store.provider_authserv_id_for_message(message)?;
    let gmail = store.is_gmail_for_message(message)?;
    Ok(options_from_raw_for(&raw, provider_id.as_deref(), gmail))
}

/// [`unsubscribe_options`] for raw message bytes, for an account with no
/// provider authserv-id set.
pub fn options_from_raw(raw: &[u8]) -> Option<UnsubscribeOptions> {
    options_from_raw_with(raw, None)
}

/// [`options_from_raw`] for an account whose provider authserv-id is
/// `provider_authserv_id` (M5-08, see
/// [`mailcrane_mime::auth::trusted_results_with`]).
pub fn options_from_raw_with(
    raw: &[u8],
    provider_authserv_id: Option<&str>,
) -> Option<UnsubscribeOptions> {
    options_from_raw_for(raw, provider_authserv_id, false)
}

/// [`options_from_raw_with`] for an account that may be Gmail (#441): the
/// trusted header is chosen by `crate::phishing::trusted_header`.
///
/// Each `List-Unsubscribe` line is parsed on its own (#3160), the last one
/// first: that is the instance a DKIM signature covers (RFC 6376 §5.4.2), and
/// a relay adds lines above it, so its ways come ahead of the others'. The web
/// page is the last line's first `https:` URI, else its first `http:` one,
/// else the same from the other lines; one-click only ever names an `https:`
/// URI from the last line (RFC 8058 §3.1, §4).
pub fn options_from_raw_for(
    raw: &[u8],
    provider_authserv_id: Option<&str>,
    gmail: bool,
) -> Option<UnsubscribeOptions> {
    let parsed = parse_message(raw).ok()?;
    // An IDN domain becomes its A-labels, so the address passes compose's check (#1057).
    let to_ascii = |d: &str| {
        let ascii = url::quirks::domain_to_ascii(d);
        (!ascii.is_empty()).then_some(ascii)
    };
    let post = parsed.list_unsubscribe_post.as_deref();
    // Bottom-most line first. Lines are parsed apart, so a malformed one (an unclosed `<`) can't
    // swallow the next line's URI, and bracket or bare mode is chosen per line.
    let mut lines = parsed.list_unsubscribe.iter().rev();
    let signed = parse_list_unsubscribe_with(lines.next()?, post, to_ascii);
    let mut list = signed.clone();
    for line in lines {
        let more = parse_list_unsubscribe_with(line, post, to_ascii);
        list.https.extend(more.https);
        list.http.extend(more.http);
        list.mailto.extend(more.mailto);
    }
    if list.is_empty() {
        return None;
    }
    let sender = parsed
        .from
        .first()
        .map(|a| a.email.clone())
        .unwrap_or_default();
    let from_domain = sender.rsplit_once('@').map(|(_, d)| d).unwrap_or_default();
    // RFC 8058 §4: a valid DKIM signature that covers both unsubscribe fields. The provider says
    // which domain passed; that domain's signatures must sign both, or the one-click target is one
    // the signer never vouched for (#3185).
    let authenticated = crate::phishing::trusted_header(&parsed.trace, provider_authserv_id, gmail)
        .map(dkim_pass_domains)
        .unwrap_or_default()
        .iter()
        .any(|d| {
            dkim_aligned(d, from_domain)
                // `d=` is in A-labels (RFC 6376 §3.5); the provider may name an IDN in U-labels.
                && to_ascii(d).is_some_and(|d| {
                    dkim_signs(
                        &parsed.dkim_signatures,
                        &d,
                        &["list-unsubscribe", "list-unsubscribe-post"],
                    )
                })
        });
    // Only a URI the url crate parses (#2582 review): one it rejects, such as a host with a
    // full-width solidus, can be neither posted to nor named by `check_link`, so offering it would
    // leave a confirmation with nothing to confirm and hide the mailto behind it.
    let parses = |uris: &[String]| uris.iter().find(|u| url::Url::parse(u).is_ok()).cloned();
    // The browser page: the last line's https one, else its http one, and only then another
    // line's, so a line added above can't replace the sender's page (#3160 review). An http page
    // is named by the confirmation with its "Not secure" warning. One-click stays https only (RFC
    // 8058 §3.1): an http page is never posted to.
    let web = parses(&signed.https)
        .or_else(|| parses(&signed.http))
        .or_else(|| parses(&list.https))
        .or_else(|| parses(&list.http));
    let options = UnsubscribeOptions {
        sender,
        // Only a URI from the last line, the one the DKIM pass can cover: a line added above it
        // is never posted to.
        one_click: if signed.one_click && authenticated {
            parses(&signed.https)
        } else {
            None
        },
        mailto: list.mailto.first().cloned(),
        web,
    };
    (!options.is_empty()).then_some(options)
}

/// Sends the RFC 8058 one-click request for `message`. Call only after the
/// user confirmed. `extra_roots` is for tests (an extra trusted root
/// certificate); the apps pass none.
pub async fn one_click_unsubscribe(
    store: &Store,
    message: MessageId,
    extra_roots: &[Vec<u8>],
) -> Result<OneClickOutcome, UnsubscribeError> {
    let raw = store
        .get_body(message)?
        .ok_or(UnsubscribeError::UnknownMessage)?;
    let provider_id = store.provider_authserv_id_for_message(message)?;
    let gmail = store.is_gmail_for_message(message)?;
    let target = options_from_raw_for(&raw, provider_id.as_deref(), gmail)
        .and_then(|o| o.one_click)
        .ok_or(UnsubscribeError::NotOffered)?;
    post_one_click(&target, extra_roots).await
}

/// Posts to `target`. A 2xx is [`OneClickOutcome::Confirmed`]; a 301, 302,
/// 303, 307 or 308 is [`OneClickOutcome::Redirected`], not followed (RFC 9110
/// §15.3, §15.4; M4-10); any other status, other 3xx included, is
/// [`UnsubscribeError::Refused`].
pub async fn post_one_click(
    target: &str,
    extra_roots: &[Vec<u8>],
) -> Result<OneClickOutcome, UnsubscribeError> {
    let url = url::Url::parse(target).map_err(|_| UnsubscribeError::NotOffered)?;
    let status = http::post(&url, extra_roots).await?;
    tracing::debug!(status, "one-click unsubscribe answered");
    match status {
        200..=299 => Ok(OneClickOutcome::Confirmed),
        301 | 302 | 303 | 307 | 308 => Ok(OneClickOutcome::Redirected(status)),
        _ => Err(UnsubscribeError::Refused(status)),
    }
}

#[cfg(test)]
mod tests;
