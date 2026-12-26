//! Blocked senders (#3017): one tap, and a sender's mail goes to the Trash
//! on every account type.
//!
//! An entry is an exact address (`ann@example.org`) or a domain
//! (`example.org`, which covers its subdomains too). It is matched against
//! the From address only, never the display name or Reply-To.
//!
//! Where the account's ManageSieve server runs Mailcrane's script, the
//! block list goes into it first ([`crate::rules::server`]), so the server
//! bins the mail before the phone sees it. On the device,
//! [`crate::rules::apply_new`] (JMAP: [`crate::rules::apply_block_list`])
//! moves a new inbox message from a blocked sender to the Trash before the
//! user's rules run, which also catches one delivered before the script was
//! up, and new-mail notifications wait for that
//! (`Store::take_new_mail`). With no Trash folder, the message is marked
//! read and stays in the inbox.

use crate::actions::{apply_undoable_action, Action, ActionError, Applied};
use crate::events::EventListener;
use mailcrane_store::TrustKind;
use mailcrane_store::{
    AccountId, BlockInsert, FolderRole, MessageId, RuleCondition, Store, StoreError,
};
pub use mailcrane_store::{BlockKind, BlockedSender, MAX_BLOCKED_SENDERS};

/// Why a sender could not be blocked or unblocked. Nothing was changed.
#[derive(Debug, thiserror::Error)]
pub enum BlockError {
    /// Not an address or a domain name, or it holds a control, bidi or
    /// invisible character.
    #[error("not an address or domain")]
    Invalid,
    /// One of the user's own addresses or identities, or a domain that
    /// holds one: blocking it would bin the user's own mail.
    #[error("one of your own addresses")]
    OwnAddress,
    /// A free-mail domain (`gmail.com`) or a public suffix (`co.uk`): many
    /// people share it, so the app blocks the address instead.
    #[error("a domain many people share")]
    SharedDomain,
    /// The account already has [`MAX_BLOCKED_SENDERS`] entries.
    #[error("too many blocked senders")]
    TooMany,
    /// A message to move doesn't belong to this account.
    #[error("a message of another account")]
    OtherAccount,
    /// Moving the chosen messages failed.
    #[error("action failed: {0}")]
    Action(ActionError),
    /// The local database failed.
    #[error("store error: {0}")]
    Store(#[from] StoreError),
}

impl From<ActionError> for BlockError {
    fn from(e: ActionError) -> Self {
        match e {
            ActionError::Store(e) => Self::Store(e),
            other => Self::Action(other),
        }
    }
}

/// What [`block`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockOutcome {
    /// The entry as stored (lower case, A-label domain).
    pub value: String,
    /// False when it was blocked already: nothing new was stored.
    pub added: bool,
    /// The move of the chosen messages, whose account queue to replay.
    pub applied: Option<Applied>,
}

/// The stored form of an entry: lower case, the domain as A-labels
/// (IDNA, so `bücher.example` and `xn--bcher-kva.example` are one entry),
/// no trailing dot; `None` for anything else, as
/// [`crate::trusted_images::normalize`] decides.
pub fn normalize(kind: BlockKind, value: &str) -> Option<String> {
    let kind = match kind {
        BlockKind::Address => TrustKind::Address,
        BlockKind::Domain => TrustKind::Domain,
    };
    crate::trusted_images::normalize(kind, value)
}

/// Whether `address` is in `domain` or one of its subdomains:
/// `b@mail.example.org` is in `example.org`, `a@notexample.org` is not.
/// Compared label by label, never as a substring. Both are [`normalize`]d
/// already (the stored entries are): this runs for every entry on every new
/// message, so it never normalises again.
pub fn address_in_domain(address: &str, domain: &str) -> bool {
    address
        .rsplit_once('@')
        .is_some_and(|(_, from)| domain_in(from, domain))
}

/// Whether the domain `from` is `domain` or a subdomain of it, label by
/// label; both normalised.
pub fn domain_in(from: &str, domain: &str) -> bool {
    !domain.is_empty()
        && (from == domain
            || from
                .strip_suffix(domain)
                .is_some_and(|rest| rest.ends_with('.')))
}

/// The normalised domain of a From address, whatever its local part: a
/// quoted one (`"a b"@example.org`, RFC 5322 §3.4.1) that [`normalize`]
/// refuses as an address still has a domain a domain entry blocks, as the
/// server's `address :domain` test sees it.
pub fn address_domain(address: &str) -> Option<String> {
    let (_, domain) = address.trim().rsplit_once('@')?;
    normalize(BlockKind::Domain, domain.trim_end_matches('>'))
}

/// The user's own addresses, on every account: each account's address
/// and its JMAP identities (`*@domain` wildcards as their domain).
fn own_addresses(store: &Store) -> Result<(Vec<String>, Vec<String>), StoreError> {
    let mut addresses = Vec::new();
    let mut domains = Vec::new();
    for a in store.list_accounts()? {
        addresses.extend(normalize(BlockKind::Address, &a.details.email));
        for i in store.jmap_identities(a.id)? {
            match i.email.strip_prefix("*@") {
                Some(d) => domains.extend(normalize(BlockKind::Domain, d)),
                None => addresses.extend(normalize(BlockKind::Address, &i.email)),
            }
        }
    }
    Ok((addresses, domains))
}

/// Why `value` (normalised) may not be blocked, if it may not.
fn refusal(store: &Store, kind: BlockKind, value: &str) -> Result<Option<BlockError>, StoreError> {
    let (own, own_domains) = own_addresses(store)?;
    let refused = match kind {
        BlockKind::Address => {
            let domain = value.rsplit_once('@').map(|(_, d)| d).unwrap_or_default();
            (own.iter().any(|a| a == value) || own_domains.iter().any(|d| d == domain))
                .then_some(BlockError::OwnAddress)
        }
        BlockKind::Domain => {
            if crate::freemail::is_freemail(value) || mailcrane_mime::auth::is_public_suffix(value)
            {
                Some(BlockError::SharedDomain)
            } else if own.iter().any(|a| address_in_domain(a, value))
                || own_domains
                    .iter()
                    .any(|d| address_in_domain(&format!("x@{d}"), value))
            {
                Some(BlockError::OwnAddress)
            } else {
                None
            }
        }
    };
    Ok(refused)
}

/// Blocks `value` on `account` and moves `messages` (the ones the user
/// chose, all in one folder of this account) to the Trash with the normal
/// undoable action, held for the Undo window until `due`. With no Trash
/// folder they are marked read instead. Blocking an entry already there
/// stores nothing new and still moves the messages.
///
/// Refused, with nothing changed: an own address or a domain holding one
/// ([`BlockError::OwnAddress`]), a free-mail domain or public suffix
/// ([`BlockError::SharedDomain`]), the cap ([`BlockError::TooMany`]), or a
/// move that fails (the new entry is taken back).
#[allow(clippy::too_many_arguments)]
pub fn block(
    store: &Store,
    account: AccountId,
    kind: BlockKind,
    value: &str,
    messages: &[MessageId],
    now: i64,
    due: i64,
    listener: &dyn EventListener,
) -> Result<BlockOutcome, BlockError> {
    let value = normalize(kind, value).ok_or(BlockError::Invalid)?;
    if let Some(e) = refusal(store, kind, &value)? {
        return Err(e);
    }
    for id in messages {
        let header = store
            .get_message_header(*id)?
            .ok_or(BlockError::Action(ActionError::UnknownMessage))?;
        let folder = store
            .get_folder(header.details.folder_id)?
            .ok_or(BlockError::Action(ActionError::UnknownFolder))?;
        if folder.details.account_id != account {
            return Err(BlockError::OtherAccount);
        }
    }
    // Everything that can fail before the move is done before the entry is
    // stored, so a refusal leaves nothing behind.
    let action = match trash(store, account)? {
        Some(to) => Action::Move { to },
        None => Action::MarkRead,
    };
    let added = match store.block_sender(account, kind, &value, now)? {
        BlockInsert::Added => true,
        BlockInsert::AlreadyThere => false,
        BlockInsert::Full => return Err(BlockError::TooMany),
    };
    match apply_undoable_action(store, messages, action, now, due, listener) {
        Ok(applied) => {
            if added {
                server_check_soon(store, account);
            }
            Ok(BlockOutcome {
                value,
                added,
                applied,
            })
        }
        Err(e) => {
            // Taken back; the move's error is the answer either way.
            if added {
                if let Err(undo) = store.unblock_sender(account, kind, &value) {
                    tracing::warn!(error = %undo, "a refused block was not taken back");
                }
            }
            Err(e.into())
        }
    }
}

/// Asks the next sync to send the changed list to the server at once. The
/// change itself is made: a failure here only means the usual wait.
fn server_check_soon(store: &Store, account: AccountId) {
    if let Err(error) = crate::rules::server::block_list_changed(store, account) {
        tracing::warn!(%error, "the block list's server check was not brought forward");
    }
}

/// Unblocks `value` on `account`. Mail already in the Trash stays there.
/// Returns whether it was blocked.
pub fn unblock(
    store: &Store,
    account: AccountId,
    kind: BlockKind,
    value: &str,
) -> Result<bool, BlockError> {
    let value = normalize(kind, value).ok_or(BlockError::Invalid)?;
    let removed = store.unblock_sender(account, kind, &value)?;
    if removed {
        // The server's script still bins their mail until it is replaced.
        server_check_soon(store, account);
    }
    Ok(removed)
}

/// The account's blocked senders, oldest first.
pub fn list(store: &Store, account: AccountId) -> Result<Vec<BlockedSender>, StoreError> {
    store.blocked_senders(account)
}

/// Whether mail from `address` is blocked on `account`, by an address
/// entry or a domain entry for its domain or a parent of it.
pub fn is_blocked(store: &Store, account: AccountId, address: &str) -> Result<bool, StoreError> {
    let exact = normalize(BlockKind::Address, address);
    let domain = address_domain(address);
    Ok(conditions(store, account)?.iter().any(|(c, _)| match c {
        RuleCondition::FromAddress(v) => exact.as_ref() == Some(v),
        RuleCondition::FromDomain(d) => domain.as_deref().is_some_and(|f| domain_in(f, d)),
        _ => false,
    }))
}

/// How long before an entry was made the server may have received mail it
/// still bins: the server's clock against the device's, and mail that came
/// in while the user was choosing to block.
pub(crate) const BLOCK_SLACK_SECS: i64 = 600;

/// The block list as rule conditions, any one of which matches, each with
/// when it was made: an entry bins only mail the server received after
/// that (less [`BLOCK_SLACK_SECS`]), never older mail the device comes to
/// look at later (a JMAP inbox's history, older mail loaded by scrolling).
pub(crate) fn conditions(
    store: &Store,
    account: AccountId,
) -> Result<Vec<(RuleCondition, i64)>, StoreError> {
    Ok(store
        .blocked_senders(account)?
        .into_iter()
        .map(|b| {
            let condition = match b.kind {
                BlockKind::Address => RuleCondition::FromAddress(b.value),
                BlockKind::Domain => RuleCondition::FromDomain(b.value),
            };
            (condition, b.created_at)
        })
        .collect())
}

/// The account's Trash folder.
pub(crate) fn trash(
    store: &Store,
    account: AccountId,
) -> Result<Option<mailcrane_store::FolderId>, StoreError> {
    Ok(store
        .list_folders(account)?
        .into_iter()
        .find(|f| f.details.role == Some(FolderRole::Trash) && f.details.selectable)
        .map(|f| f.id))
}

#[cfg(test)]
mod tests;
