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

use crate::actions::{
    apply_undoable_action, apply_undoable_bulk_action, undo_bulk, Action, ActionError, Applied,
    MAX_BULK,
};
use crate::events::EventListener;
use crate::links::check::{imitates_latin, one_script_per_label};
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
    /// The account has no Trash folder to move the chosen messages to
    /// ([`block_many`] only; [`block`] marks them read).
    #[error("the account has no Trash folder")]
    NoTrash,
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

/// A free-mail domain or a public suffix: many people share it.
fn is_shared_domain(domain: &str) -> bool {
    crate::freemail::is_freemail(domain) || mailcrane_mime::auth::is_public_suffix(domain)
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
            if is_shared_domain(value) {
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
    check_account(store, account, messages)?;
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

/// Refuses messages that are gone or belong to another account.
fn check_account(
    store: &Store,
    account: AccountId,
    messages: &[MessageId],
) -> Result<(), BlockError> {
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
    Ok(())
}

/// The most different senders "Block sender" offers at once (#3025): with
/// more in a selection the action isn't offered.
pub const MAX_BLOCK_CANDIDATES: usize = 20;

/// A sender the chosen messages offer to block (#3025).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockCandidate {
    pub account: AccountId,
    /// The From address, normalised; never the display name.
    pub address: String,
    /// Its domain, unless blocking that would be refused: many people share
    /// it, or it holds an own address.
    pub domain: Option<String>,
    /// The chosen messages from it.
    pub messages: Vec<MessageId>,
}

/// The senders of `messages`, each once per account, in the order they first
/// appear. A message that is gone, or whose From isn't an address that can be
/// blocked, is left out. Empty when there are more than
/// [`MAX_BLOCK_CANDIDATES`] senders or [`MAX_BULK`] messages: then nothing is
/// offered. An own address is listed only on its own, where choosing it says
/// why it is refused: among others it would refuse them too.
pub fn candidates(
    store: &Store,
    messages: &[MessageId],
) -> Result<Vec<BlockCandidate>, StoreError> {
    if messages.len() > MAX_BULK {
        return Ok(Vec::new());
    }
    let mut out: Vec<BlockCandidate> = Vec::new();
    // Own addresses: offered only when nobody else is, and counted apart.
    // One more than the limit is kept, to tell that there are too many.
    let mut own: Vec<BlockCandidate> = Vec::new();
    let mut accounts = std::collections::HashMap::new();
    let mut seen = std::collections::HashSet::with_capacity(messages.len());
    for id in messages {
        if !seen.insert(*id) {
            continue;
        }
        let Some(header) = store.get_message_header(*id)? else {
            continue;
        };
        let from = header.details.from_addr.as_deref().unwrap_or_default();
        let Some(address) = normalize(BlockKind::Address, from) else {
            continue;
        };
        let folder = header.details.folder_id;
        let account = match accounts.get(&folder) {
            Some(account) => *account,
            None => {
                let Some(row) = store.get_folder(folder)? else {
                    continue;
                };
                accounts.insert(folder, row.details.account_id);
                row.details.account_id
            }
        };
        if let Some(known) = out
            .iter_mut()
            .chain(&mut own)
            .find(|c| c.account == account && c.address == address)
        {
            known.messages.push(*id);
            continue;
        }
        let refused = refusal(store, BlockKind::Address, &address)?.is_some();
        if refused && own.len() > MAX_BLOCK_CANDIDATES {
            continue;
        }
        if !refused && out.len() >= MAX_BLOCK_CANDIDATES {
            return Ok(Vec::new());
        }
        let domain = match address_domain(&address) {
            Some(d) if refusal(store, BlockKind::Domain, &d)?.is_none() => Some(d),
            _ => None,
        };
        let list = if refused { &mut own } else { &mut out };
        list.push(BlockCandidate {
            account,
            address,
            domain,
            messages: vec![*id],
        });
    }
    if !out.is_empty() {
        return Ok(out);
    }
    if own.len() > MAX_BLOCK_CANDIDATES {
        own.clear();
    }
    Ok(own)
}

/// An entry of an account's block list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockEntry {
    pub account: AccountId,
    pub kind: BlockKind,
    /// Normalised in what the core returns, not necessarily in what it takes.
    pub value: String,
}

/// One sender the user chose to block, with the messages to move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockChoice {
    pub entry: BlockEntry,
    pub messages: Vec<MessageId>,
}

/// What [`block_many`] did. Its Undo is [`undo_bulk`] of `messages`, then
/// [`unblock`] of each entry in `added`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockedMany {
    /// The entries that are new: one blocked before isn't in it, so Undo
    /// leaves it blocked.
    pub added: Vec<BlockEntry>,
    /// Accounts with a move queued, whose queues to replay.
    pub accounts: Vec<AccountId>,
    /// The messages that moved.
    pub messages: Vec<MessageId>,
    /// Messages left where they are because a wake is moving them (#544).
    pub skipped_waking: Vec<MessageId>,
}

/// Blocks every one of `choices` and moves their messages, from whichever
/// folders, to their account's Trash, held for the Undo window until `due`
/// (#3025). All or nothing: refused as [`block`] refuses, and with
/// [`BlockError::NoTrash`] when an account has no Trash folder.
pub fn block_many(
    store: &Store,
    choices: &[BlockChoice],
    now: i64,
    due: i64,
    listener: &dyn EventListener,
) -> Result<BlockedMany, BlockError> {
    // Everything is checked before anything is written.
    let mut entries = Vec::with_capacity(choices.len());
    let mut moves: Vec<(AccountId, Action, Vec<MessageId>)> = Vec::new();
    for choice in choices {
        let BlockEntry {
            account,
            kind,
            value,
        } = &choice.entry;
        let value = normalize(*kind, value).ok_or(BlockError::Invalid)?;
        if let Some(e) = refusal(store, *kind, &value)? {
            return Err(e);
        }
        check_account(store, *account, &choice.messages)?;
        match moves.iter_mut().find(|(a, _, _)| a == account) {
            Some((_, _, messages)) => messages.extend(&choice.messages),
            None => {
                let to = trash(store, *account)?.ok_or(BlockError::NoTrash)?;
                moves.push((*account, Action::Move { to }, choice.messages.clone()));
            }
        }
        entries.push(BlockEntry {
            account: *account,
            kind: *kind,
            value,
        });
    }
    let mut done = BlockedMany::default();
    match write_many(store, entries, &moves, now, due, listener, &mut done) {
        Ok(()) => {
            for (account, _, _) in &moves {
                if done.added.iter().any(|e| e.account == *account) {
                    server_check_soon(store, *account);
                }
            }
            Ok(done)
        }
        Err(e) => {
            // Taken back; the first error is the answer either way.
            if let Err(undo) = take_back(store, &done, listener) {
                tracing::warn!(error = %undo, "a refused block was not taken back");
            }
            Err(e)
        }
    }
}

/// The writes of [`block_many`], noted in `done` as they are made.
fn write_many(
    store: &Store,
    entries: Vec<BlockEntry>,
    moves: &[(AccountId, Action, Vec<MessageId>)],
    now: i64,
    due: i64,
    listener: &dyn EventListener,
    done: &mut BlockedMany,
) -> Result<(), BlockError> {
    for entry in entries {
        match store.block_sender(entry.account, entry.kind, &entry.value, now)? {
            BlockInsert::Added => done.added.push(entry),
            BlockInsert::AlreadyThere => {}
            BlockInsert::Full => return Err(BlockError::TooMany),
        }
    }
    for (_, action, messages) in moves {
        let applied = apply_undoable_bulk_action(store, messages, *action, now, due, listener)?;
        done.accounts.extend(applied.accounts);
        done.messages.extend(applied.messages);
        done.skipped_waking.extend(applied.skipped_waking);
    }
    Ok(())
}

/// Removes the entries `done` added and puts its messages back.
fn take_back(
    store: &Store,
    done: &BlockedMany,
    listener: &dyn EventListener,
) -> Result<(), BlockError> {
    // Each is tried even when another fails: as little as possible stays.
    let mut result = undo_bulk(store, &done.messages, listener)
        .map(|_| ())
        .map_err(BlockError::from);
    for e in &done.added {
        let removed = store.unblock_sender(e.account, e.kind, &e.value);
        result = result.and(removed.map(|_| ()).map_err(BlockError::from));
    }
    result
}

/// An entry as the user reads it: the domain in Unicode, but only when that
/// normalises back to the same entry and can't pass for a Latin name, as for
/// links ([`crate::links`]); else as stored (`xn--`). Bidi, control and
/// invisible characters never normalise, so none is shown.
pub fn display(kind: BlockKind, value: &str) -> String {
    let (local, domain) = match value.rsplit_once('@') {
        Some((local, domain)) => (Some(local), domain),
        None => (None, value),
    };
    let host = url::quirks::domain_to_unicode(domain);
    if !one_script_per_label(&host) || imitates_latin(&host) {
        return value.to_owned();
    }
    let unicode = match local {
        Some(local) => format!("{local}@{host}"),
        None => host,
    };
    if normalize(kind, &unicode).as_deref() == Some(value) {
        unicode
    } else {
        value.to_owned()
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
