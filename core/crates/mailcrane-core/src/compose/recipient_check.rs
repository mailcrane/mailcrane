//! Compose's recipient checks (#3020): a plain note when a recipient is
//! outside the account's own domains, and whether a Reply all reaches enough
//! people to ask first. Both only inform: nothing here stops a send, sends
//! anything or reaches a server.
//!
//! Only the address's domain counts, never its display name, so a name such
//! as `"Boss (corp.example)" <x@evil.example>` is outside. Domains are
//! compared lower case as A-labels (IDNA), label by label: a subdomain of an
//! own domain is inside (`mail.corp.example` in `corp.example`), a look-alike
//! is not (`notcorp.example`, `corp.example.evil.net`).

use std::collections::HashSet;

use mailcrane_store::{AccountId, MessageId, RecipientChecksRow, Store, StoreError};

use super::{ReplyError, ReplyKind};

use crate::blocked::{domain_in, normalize, BlockKind};

/// Reply all to this many people or more asks first, unless the user changed
/// it (#3020).
pub const DEFAULT_REPLY_ALL_THRESHOLD: u32 = 10;

/// Most domains an own-domain list holds.
pub const MAX_OWN_DOMAINS: usize = 100;

/// An account's recipient checks, as Compose and Settings use them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipientChecks {
    /// The account's own domains, lower case, as A-labels. Empty turns the
    /// note off for the account: every recipient would be "outside".
    pub own_domains: Vec<String>,
    /// True while the user hasn't edited the list: it is then the account
    /// address's domain, or none for a free-mail address.
    pub own_domains_default: bool,
    /// Whether Compose notes recipients outside [`Self::own_domains`].
    pub outside_note: bool,
    /// Reply all to this many people or more asks first; 0 never asks.
    pub reply_all_threshold: u32,
}

/// Why an own-domain list wasn't saved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OwnDomainsError {
    /// The entry at this position isn't a domain name.
    #[error("entry {0} is not a domain name")]
    NotADomain(usize),
    /// More than [`MAX_OWN_DOMAINS`] domains.
    #[error("too many domains")]
    TooMany,
    /// The account doesn't exist.
    #[error("account not found")]
    NotFound,
    /// The local database failed.
    #[error("storage failure")]
    Storage,
}

impl From<StoreError> for OwnDomainsError {
    fn from(e: StoreError) -> Self {
        tracing::warn!(error = %e, "own domains not saved");
        Self::Storage
    }
}

/// A domain as the user typed it for the list, cleaned: surrounding spaces,
/// a leading `@` or `*.` and a trailing dot go, and it is lower case as
/// A-labels (`Bücher.Example` is `xn--bcher-kva.example`). `None` for
/// anything that isn't a domain name with a dot: an address, a URL, an IP
/// address or a single label.
pub fn normalize_own_domain(input: &str) -> Option<String> {
    let d = input.trim();
    let d = d.strip_prefix('@').unwrap_or(d);
    let d = d.strip_prefix("*.").unwrap_or(d);
    if d.is_empty() || d.contains(char::is_whitespace) || d.contains('@') {
        return None;
    }
    let ascii = normalize(BlockKind::Domain, d)?;
    let ip = ascii.parse::<std::net::Ipv4Addr>().is_ok();
    (ascii.contains('.') && !ip).then_some(ascii)
}

/// The own domains an account starts with: its address's domain, or none for
/// a free-mail address ([`crate::freemail`]), where the note would always
/// show.
pub fn default_own_domains(account_email: &str) -> Vec<String> {
    account_email
        .rsplit_once('@')
        .and_then(|(_, d)| normalize_own_domain(d))
        .filter(|d| !crate::freemail::is_freemail(d))
        .into_iter()
        .collect()
}

/// Cleans every entry of `list` ([`normalize_own_domain`]) and drops
/// duplicates, keeping the first. An entry that isn't a domain is refused
/// with its position; an empty one is skipped.
pub fn clean_own_domains(list: &[String]) -> Result<Vec<String>, OwnDomainsError> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (i, entry) in list.iter().enumerate() {
        if entry.trim().is_empty() {
            continue;
        }
        let domain = normalize_own_domain(entry).ok_or(OwnDomainsError::NotADomain(i))?;
        if seen.insert(domain.clone()) {
            out.push(domain);
        }
    }
    if out.len() > MAX_OWN_DOMAINS {
        return Err(OwnDomainsError::TooMany);
    }
    Ok(out)
}

/// The account's recipient checks, or `None` if it doesn't exist. A stored
/// list that doesn't read (a damaged file) counts as the default.
pub fn recipient_checks(
    store: &Store,
    account: AccountId,
) -> Result<Option<RecipientChecks>, StoreError> {
    let Some(row) = store.get_recipient_checks(account)? else {
        return Ok(None);
    };
    let Some(acc) = store.get_account(account)? else {
        return Ok(None);
    };
    Ok(Some(from_row(&row, &acc.details.email)))
}

fn from_row(row: &RecipientChecksRow, email: &str) -> RecipientChecks {
    let stored = row
        .own_domains_json
        .as_deref()
        .and_then(|j| serde_json::from_str::<Vec<String>>(j).ok())
        .and_then(|list| clean_own_domains(&list).ok());
    RecipientChecks {
        own_domains_default: stored.is_none(),
        own_domains: stored.unwrap_or_else(|| default_own_domains(email)),
        outside_note: row.outside_note,
        reply_all_threshold: row.reply_all_threshold,
    }
}

/// Saves the account's own-domain list, cleaned ([`clean_own_domains`]), or
/// goes back to the default with `None`. Returns the checks as saved.
pub fn set_own_domains(
    store: &Store,
    account: AccountId,
    list: Option<&[String]>,
) -> Result<RecipientChecks, OwnDomainsError> {
    let json = match list {
        Some(list) => {
            let cleaned = clean_own_domains(list)?;
            Some(serde_json::to_string(&cleaned).map_err(|_| OwnDomainsError::Storage)?)
        }
        None => None,
    };
    if !store.set_own_domains_json(account, json.as_deref())? {
        return Err(OwnDomainsError::NotFound);
    }
    recipient_checks(store, account)?.ok_or(OwnDomainsError::NotFound)
}

/// The To and Cc recipients of a draft whose domain is outside
/// `own_domains`, each address once (compared ignoring case), in the order
/// written. Empty when `own_domains` is: the check is off for the account.
/// Bcc isn't checked: the user chose each one apart, and nobody else sees
/// them. An entry that isn't a valid address is left to the recipient
/// check that marks it. Linear in the number of recipients.
pub fn outside_recipients(own_domains: &[String], to: &[String], cc: &[String]) -> Vec<String> {
    if own_domains.is_empty() {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in to.iter().chain(cc) {
        let Ok(list) = mailcrane_mime::parse_address_list(entry) else {
            continue;
        };
        for address in list {
            let Some((_, domain)) = address.email.rsplit_once('@') else {
                continue;
            };
            // A domain that parses but doesn't normalise (a bare IPv4
            // address, a Punycode label that doesn't decode) can't be under
            // any own domain, so it is outside, never skipped (#3020 review).
            let inside = normalize(BlockKind::Domain, domain)
                .is_some_and(|domain| own_domains.iter().any(|own| domain_in(&domain, own)));
            if !inside && seen.insert(address.email.to_lowercase()) {
                out.push(address.email);
            }
        }
    }
    out
}

/// Whether a Reply all reaching `count` people asks first, with the
/// account's `threshold`: at the threshold or above, never for 0.
pub fn needs_reply_all_confirm(count: usize, threshold: u32) -> bool {
    threshold > 0 && u32::try_from(count).unwrap_or(u32::MAX) >= threshold
}

/// How many people a Reply all to `message` reaches: the To and Cc of the
/// draft [`super::prepare_reply`] would make, so the count is the one
/// Compose shows (the account's address left out). Before the body is
/// downloaded, an estimate from the header row: the sender and every To and
/// Cc address once, ignoring case, less the account's address and its JMAP
/// identities' (as the draft leaves them out). The row has
/// no Reply-To, so a message with one can count one more or one fewer than
/// the draft will; the question is a reminder, and Compose shows the real
/// list either way.
pub fn reply_all_reach(store: &Store, message: MessageId) -> Result<usize, ReplyError> {
    match super::prepare_reply(store, message, ReplyKind::ReplyAll, "") {
        Ok(draft) => Ok(draft.to.len() + draft.cc.len()),
        Err(ReplyError::BodyNotDownloaded) => reach_from_header(store, message),
        Err(e) => Err(e),
    }
}

/// How many people a Reply all to `message` reaches, when that is at or
/// above its account's threshold, so the app asks first; `None` when it
/// doesn't ask. Reads only the database.
pub fn reply_all_to_confirm(
    store: &Store,
    message: MessageId,
) -> Result<Option<usize>, ReplyError> {
    let (_, account) = header_and_account(store, message)?;
    let threshold = store
        .get_recipient_checks(account.id)
        .map_err(|_| ReplyError::Storage)?
        .ok_or(ReplyError::NotFound)?
        .reply_all_threshold;
    if threshold == 0 {
        return Ok(None);
    }
    let count = reply_all_reach(store, message)?;
    Ok(needs_reply_all_confirm(count, threshold).then_some(count))
}

fn header_and_account(
    store: &Store,
    message: MessageId,
) -> Result<(mailcrane_store::MessageHeader, mailcrane_store::Account), ReplyError> {
    let header = store
        .get_message_header(message)
        .map_err(|_| ReplyError::Storage)?
        .ok_or(ReplyError::NotFound)?;
    let folder = store
        .get_folder(header.details.folder_id)
        .map_err(|_| ReplyError::Storage)?
        .ok_or(ReplyError::NotFound)?;
    let account = store
        .get_account(folder.details.account_id)
        .map_err(|_| ReplyError::Storage)?
        .ok_or(ReplyError::NotFound)?;
    Ok((header, account))
}

fn reach_from_header(store: &Store, message: MessageId) -> Result<usize, ReplyError> {
    let (header, account) = header_and_account(store, message)?;
    let list = |json: &str| -> Vec<String> {
        match serde_json::from_str::<serde_json::Value>(json) {
            Ok(serde_json::Value::Array(entries)) => entries
                .iter()
                .filter_map(|e| e.get("email")?.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        }
    };
    // A JMAP account's identities are the user's own addresses too; an
    // unreadable list only makes the estimate one or two high.
    let identities = store.jmap_identities(account.id).unwrap_or_default();
    let own = |email: &str| {
        identities
            .iter()
            .any(|i| super::identity::identity_covers(&i.email, email))
    };
    let mut seen = HashSet::from([account.details.email.to_lowercase()]);
    let reached = header
        .details
        .from_addr
        .iter()
        .cloned()
        .chain(list(&header.details.to_json))
        .chain(list(&header.details.cc_json))
        .filter(|email| email.contains('@') && !own(email) && seen.insert(email.to_lowercase()))
        .count();
    Ok(reached)
}

#[cfg(test)]
#[path = "recipient_check_tests.rs"]
mod tests;
