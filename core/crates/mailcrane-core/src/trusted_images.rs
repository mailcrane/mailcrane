//! Remote images for trusted senders (#555, ADR 0012).
//!
//! The user may choose to always load a sender's remote images, for one
//! address or for one exact domain. There is no global switch. A trusted entry
//! counts only when the message's From is *authenticated*: the user's own
//! provider's Authentication-Results (`trusted_results_with`, as the sender
//! check reads them, M5-07) say DKIM or DMARC passed for exactly the From
//! domain. A spoofed From, a failing check or no trusted header asks first, as
//! every other message does. Images still load with no cookies, no referrer
//! and no credentials, through the app's existing fetch path.
//!
//! Values are normalised here, never by the app: lower-case, trimmed, IDN
//! domains as A-labels, and CR, LF, NUL or more than [`MAX_VALUE_LEN`]
//! characters refused. Nothing about the list is logged.

use mailcrane_mime::auth::{parse, summarize, AuthResult};
use mailcrane_mime::ParsedMessage;
use mailcrane_store::{AccountId, Store, StoreError, TrustKind, TrustedImageSender};

/// The longest value kept (an address's practical limit, RFC 5321 §4.5.3.1).
pub const MAX_VALUE_LEN: usize = 254;

/// Why trusting or untrusting a value failed.
#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    /// The value isn't an address or domain that can be trusted: empty, too
    /// long, holding CR, LF, NUL or other characters no address has.
    #[error("not an address or domain that can be trusted")]
    Invalid,
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// The authenticated sender a message offers to trust: its From address and
/// domain, normalised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustOffer {
    pub address: String,
    pub domain: String,
}

/// `value` normalised for `kind`, or `None` if it can't be trusted.
pub fn normalize(kind: TrustKind, value: &str) -> Option<String> {
    // Control, bidi and invisible characters could make a value read as another
    // one (`x\u{202e}moc.knab@…` shown as a bank's address; #978 review). The
    // value is refused, not cleaned: the app sends it back to `trust`, and it has
    // to keep matching the From.
    if value.chars().any(|c| {
        c.is_control() || mailcrane_mime::is_bidi_control(c) || mailcrane_mime::is_invisible(c)
    }) {
        return None;
    }
    let value = value.trim();
    if value.is_empty() || value.chars().count() > MAX_VALUE_LEN {
        return None;
    }
    let out = match kind {
        TrustKind::Domain => normalize_domain(value)?,
        TrustKind::Address => {
            let (local, domain) = value.rsplit_once('@')?;
            let bad = |c: char| c.is_whitespace() || "<>()[],;:\"\\@".contains(c);
            if local.is_empty() || local.chars().any(bad) {
                return None;
            }
            format!("{}@{}", local.to_lowercase(), normalize_domain(domain)?)
        }
    };
    (out.len() <= MAX_VALUE_LEN).then_some(out)
}

/// A domain in lower-case A-label form (IDN to punycode), without a trailing
/// dot; `None` for anything that isn't a domain name.
fn normalize_domain(domain: &str) -> Option<String> {
    let domain = domain.trim().trim_end_matches('.').to_lowercase();
    if domain.is_empty() || domain.starts_with('.') || domain.contains("..") {
        return None;
    }
    let ascii = url::quirks::domain_to_ascii(&domain);
    // An empty answer is a domain the IDNA rules refuse; a bracketed one is an IP literal.
    if ascii.is_empty() || ascii.starts_with('[') || ascii.contains(['/', ':', '@', ' ']) {
        return None;
    }
    Some(ascii)
}

/// The message's From, when it is authenticated: exactly one From address,
/// and the provider's trusted results say DKIM or DMARC passed for exactly its
/// domain. `provider_authserv_id` is the account's setting (M5-08). Never
/// for an address that shows another organisation's by itself
/// ([`crate::phishing::self_claim`], #2672), so neither is it trusted.
pub fn image_trust_offer(
    parsed: &ParsedMessage,
    provider_authserv_id: Option<&str>,
) -> Option<TrustOffer> {
    image_trust_offer_for(parsed, provider_authserv_id, false)
}

/// [`image_trust_offer`] for an account that may be Gmail (#441): the trusted
/// header is chosen as the sender check chooses it
/// (`crate::phishing::trusted_header`), so the chip and trusted images agree.
pub fn image_trust_offer_for(
    parsed: &ParsedMessage,
    provider_authserv_id: Option<&str>,
    gmail: bool,
) -> Option<TrustOffer> {
    let [from] = parsed.from.as_slice() else {
        return None;
    };
    // An address that shows another organisation's by itself
    // (`security\u{FF20}yourbank.example@x`, #2672 self-review) is never
    // offered: "Always load images from" would name the bank's address.
    if crate::phishing::self_claim(&from.email).is_some() {
        return None;
    }
    let address = normalize(TrustKind::Address, &from.email)?;
    let domain = address.rsplit_once('@')?.1.to_owned();
    let header = crate::phishing::trusted_header(&parsed.trace, provider_authserv_id, gmail)?;
    let auth = summarize(header, &domain);
    let same = |d: &Option<String>| {
        d.as_deref()
            .and_then(normalize_domain)
            .is_some_and(|d| d == domain)
    };
    let dmarc = auth.dmarc == AuthResult::Pass && same(&auth.dmarc_domain);
    // Any DKIM pass for exactly the From domain, not only the first aligned one: a subdomain's
    // signature listed first mustn't hide the domain's own (#978 review). Read through the
    // RFC 8601 parser, which knows quoted strings: a `;` inside a sender-written value such as
    // `smtp.mailfrom="x; dkim=pass header.d=bank.example"@evil.example` is not a result.
    let dkim = parse(header).results.iter().any(|r| {
        r.method == "dkim"
            && r.result == AuthResult::Pass
            && r.property("header.d")
                .or_else(|| {
                    r.property("header.i")
                        .and_then(|i| i.rsplit_once('@').map(|(_, d)| d))
                })
                .and_then(normalize_domain)
                .is_some_and(|d| d == domain)
    });
    (dmarc || dkim).then_some(TrustOffer { address, domain })
}

/// Whether to load the message's remote images without asking: its From is
/// authenticated ([`image_trust_offer`]) and the address, or its exact domain,
/// is on the account's list.
pub fn images_allowed(
    store: &Store,
    account: AccountId,
    parsed: &ParsedMessage,
    provider_authserv_id: Option<&str>,
) -> Result<bool, StoreError> {
    images_allowed_for(store, account, parsed, provider_authserv_id, false)
}

/// [`images_allowed`] for an account that may be Gmail (#441).
pub fn images_allowed_for(
    store: &Store,
    account: AccountId,
    parsed: &ParsedMessage,
    provider_authserv_id: Option<&str>,
    gmail: bool,
) -> Result<bool, StoreError> {
    match image_trust_offer_for(parsed, provider_authserv_id, gmail) {
        Some(offer) => store.image_sender_trusted(account, &offer.address, &offer.domain),
        None => Ok(false),
    }
}

/// Trusts `value` (normalised first) for `account`.
pub fn trust(
    store: &Store,
    account: AccountId,
    kind: TrustKind,
    value: &str,
    now: i64,
) -> Result<(), TrustError> {
    let value = normalize(kind, value).ok_or(TrustError::Invalid)?;
    Ok(store.trust_image_sender(account, kind, &value, now)?)
}

/// Stops trusting `value` (normalised first). Returns whether it was trusted.
/// A value [`normalize`] now refuses is removed exactly as given, so an entry
/// saved under an older, looser check can still go (#1498 self-review); if
/// no such entry was there, it is [`TrustError::Invalid`], as before.
pub fn untrust(
    store: &Store,
    account: AccountId,
    kind: TrustKind,
    value: &str,
) -> Result<bool, TrustError> {
    match normalize(kind, value) {
        Some(value) => Ok(store.untrust_image_sender(account, kind, &value)?),
        None => match store.untrust_image_sender(account, kind, value)? {
            true => Ok(true),
            false => Err(TrustError::Invalid),
        },
    }
}

/// The account's trusted entries, oldest first.
pub fn list(store: &Store, account: AccountId) -> Result<Vec<TrustedImageSender>, StoreError> {
    store.trusted_image_senders(account)
}

#[cfg(test)]
mod tests;
