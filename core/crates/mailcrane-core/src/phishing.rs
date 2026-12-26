//! Helping people spot phishing (M5-07): what the user's provider found
//! when it checked who sent a message, and From names that pretend to be
//! someone else.
//!
//! Only the `Authentication-Results` header the provider added is read
//! (RFC 8601 §5, the same rule one-click unsubscribe uses): it must name
//! the provider and sit above the point where the message entered it.
//! Results the sender wrote into the message themselves are ignored.
//! Nothing is looked up online.

use mailcrane_mime::auth::{
    gmail_results, summarize, trusted_results_with, AuthSummary, TraceHeader,
};
use mailcrane_mime::ParsedMessage;

mod display_name;

pub use display_name::{
    address_claim_warning, address_organisation, display_name_warning, name_claims_other,
    real_domain, self_claim, shown_address, unbacked_claim, DisplayNameWarning,
};
pub use mailcrane_mime::auth::AuthResult;

/// What the authentication chip says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthVerdict {
    /// DMARC passed, or there is no DMARC result and an aligned DKIM
    /// signature passed.
    Verified,
    /// Neither verified nor failed.
    NotVerified,
    /// DMARC failed, or both DKIM and SPF failed.
    Failed,
}

/// The provider's authentication results for one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderCheck {
    /// Whether a header from the user's provider was found. When `false`,
    /// every result is [`AuthResult::None`] and there is no verdict.
    pub trusted: bool,
    /// SPF, DKIM and DMARC from the trusted header.
    pub auth: AuthSummary,
    /// What to show; `None` when `trusted` is `false` (show nothing).
    pub verdict: Option<AuthVerdict>,
    /// The From name, or the From address itself before its last `@`
    /// (#2672), shows an address or domain from another organisation than
    /// the real From address (rule C). Independent of `trusted`.
    pub display_name_warning: Option<DisplayNameWarning>,
}

/// The provider's trusted Authentication-Results header among `trace`, if
/// any. The account's authserv-id setting (M5-08) takes priority when set
/// ([`trusted_results_with`]). Otherwise a Gmail account (`gmail`, #441)
/// trusts Gmail's own header by order ([`gmail_results`]: exactly one right
/// below its SMTP receipt hop), and falls back to the default rule; any
/// other account gets the default rule.
pub fn trusted_header<'a>(
    trace: &'a [TraceHeader],
    provider_authserv_id: Option<&str>,
    gmail: bool,
) -> Option<&'a str> {
    match provider_authserv_id {
        Some(id) => trusted_results_with(trace, Some(id)),
        // The default rule still applies when Gmail's own rule finds nothing
        // (#1086 review), so a message it verified before keeps its chip.
        None if gmail => gmail_results(trace).or_else(|| trusted_results_with(trace, None)),
        None => trusted_results_with(trace, None),
    }
}

/// Reads the trusted authentication results of `parsed` and checks the
/// display name of its first From address. `provider_authserv_id` is the
/// account's setting (M5-08), if any: see [`trusted_results_with`].
pub fn sender_check(parsed: &ParsedMessage, provider_authserv_id: Option<&str>) -> SenderCheck {
    sender_check_for(parsed, provider_authserv_id, false)
}

/// [`sender_check`] for an account that may be Gmail (#441): see
/// [`trusted_header`].
pub fn sender_check_for(
    parsed: &ParsedMessage,
    provider_authserv_id: Option<&str>,
    gmail: bool,
) -> SenderCheck {
    let from = parsed.from.first();
    let from_domain = from
        .and_then(|a| a.email.rsplit_once('@'))
        .map(|(_, d)| d)
        .unwrap_or_default();
    let trusted = trusted_header(&parsed.trace, provider_authserv_id, gmail);
    let auth = summarize(trusted.unwrap_or_default(), from_domain);
    SenderCheck {
        trusted: trusted.is_some(),
        verdict: trusted.map(|_| verdict(&auth)),
        auth,
        // A name's claim first; else the address's own, through a second
        // `@` (#2672 review), which no name check sees.
        display_name_warning: from.and_then(|a| {
            display_name_warning(a.name.as_deref().unwrap_or_default(), &a.email)
                .or_else(|| address_claim_warning(&a.email))
        }),
    }
}

/// The chip for a set of results (rule B4).
pub fn verdict(auth: &AuthSummary) -> AuthVerdict {
    use AuthResult::{Fail, None, Pass};
    if auth.dmarc == Pass || (auth.dmarc == None && auth.dkim == Pass && auth.dkim_aligned) {
        AuthVerdict::Verified
    } else if auth.dmarc == Fail || (auth.dkim == Fail && auth.spf == Fail) {
        AuthVerdict::Failed
    } else {
        AuthVerdict::NotVerified
    }
}

#[cfg(test)]
mod tests;
