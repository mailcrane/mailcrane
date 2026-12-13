//! Saving sent messages to the Sent folder (M2-07).
//!
//! After the outbox marks a message sent, its exact bytes (already without
//! `Bcc`) are appended to the Sent folder with `\Seen`, retried with back-off
//! like other queued work. Servers that file sent mail themselves
//! ([`ServerQuirk::AutoSavesSent`]) are skipped under the `auto` setting.
//! A failed copy is never a reason to send the message again: the message
//! stays sent, with its copy marked failed for the user to retry.
//!
//! Once a copy is in the Sent folder (appended here, or filed by the server
//! itself), that folder is synced on the same session, so the copy's row is
//! stored and an open Sent list is told (#1417).
//!
//! The write recording a copy saved is tried again after each of
//! [`super::RECORD_PAUSES`] while it fails (#1996). If every try fails, the
//! copy is in Sent but still due: [`CopiesAppended`] remembers it, so the
//! next pass marks it saved rather than appending it again.

use mailcrane_imap::{AppendFlags, ImapError, SearchAnswer, ServerQuirk, Session};
use mailcrane_store::{
    AccountId, FolderId, FolderRole, OutboxId, OutboxMessage, SaveSentCopy, SentCopy, Store,
};

use crate::actions::backoff_secs;
use crate::events::{EventListener, SyncErrorKind};
use crate::sync::{FolderSyncer, SyncConfig, SyncError};

/// The name used when the server has no Sent folder at all.
pub const SENT_FOLDER_NAME: &str = "Sent";

/// What one [`save_sent_copies`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SaveReport {
    /// Copies now in the Sent folder.
    pub saved: usize,
    /// Copies not needed (the server saves them, or the setting is never).
    pub skipped: usize,
    /// Copies refused for good.
    pub failed: usize,
    /// Copies still to upload.
    pub remaining: usize,
}

/// The Sent copies appended whose record failed on every try (#1996), for
/// one database. The FFI keeps them for the life of the process, so the
/// next pass marks them saved instead of appending them again.
pub trait CopiesAppended: Sync {
    /// The ids remembered.
    fn ids(&self) -> Vec<OutboxId>;
    fn remember(&self, id: OutboxId);
    fn forget(&self, id: OutboxId);
}

/// Remembers nothing: a copy whose record failed is appended again on the
/// next pass, unless the Message-ID search finds it. For callers that keep
/// no memory across passes, such as tests.
pub struct Forgetful;

impl CopiesAppended for Forgetful {
    fn ids(&self) -> Vec<OutboxId> {
        Vec::new()
    }
    fn remember(&self, _: OutboxId) {}
    fn forget(&self, _: OutboxId) {}
}

/// The account's Sent folder: its row id and server name.
fn find_sent(store: &Store, account: AccountId) -> Result<Option<(FolderId, String)>, SyncError> {
    Ok(store
        .list_folders(account)?
        .into_iter()
        .find(|f| f.details.role == Some(FolderRole::Sent))
        .map(|f| (f.id, f.details.remote_name)))
}

/// The Sent folder's row id and server name, creating `Sent` if the account
/// has none. Listing again tells `listener` of moves it undid (#1430).
async fn sent_folder(
    store: &Store,
    session: &mut Session,
    listener: &dyn EventListener,
    account: AccountId,
) -> Result<Option<(FolderId, String)>, SyncError> {
    if let Some(found) = find_sent(store, account)? {
        return Ok(Some(found));
    }
    if session.create_folder(SENT_FOLDER_NAME).await.is_err() {
        return Ok(None);
    }
    // List again so the new folder is saved, with its role from its name.
    let listed = session.list_folders().await?;
    crate::account::stored::save_listed_folders(store, account, &listed, listener)?;
    find_sent(store, account)
}

/// Uploads the account's pending sent copies that are due by `now`.
/// Errors only for a local database failure or a failed folder listing.
///
/// Then, when a copy was saved, or skipped because the server files its own
/// (`auto` with [`ServerQuirk::AutoSavesSent`]), syncs the Sent folder with
/// `config`, so the copy's row is stored before that folder's
/// `MessagesChanged` reaches `listener` (#1417). Without it, an open Sent
/// list showed the copy only after the next sync of that folder. That sync
/// is best effort: a failure is logged and the next sync brings the row. It
/// is skipped after connection trouble in the uploads. Only a local
/// database failure comes back as the error; the copies are recorded by
/// then.
///
/// It remembers nothing across passes ([`Forgetful`]): the app's passes
/// use [`save_sent_copies_remembering`] (#1996).
pub async fn save_sent_copies(
    store: &Store,
    session: &mut Session,
    listener: &dyn EventListener,
    account: AccountId,
    now: i64,
    config: SyncConfig,
) -> Result<SaveReport, SyncError> {
    save_sent_copies_remembering(store, session, listener, account, now, config, &Forgetful).await
}

/// [`save_sent_copies`], marking the copies `appended` remembers saved
/// first, without appending them again, and remembering there each copy
/// appended whose record failed on every try (#1996).
pub async fn save_sent_copies_remembering(
    store: &Store,
    session: &mut Session,
    listener: &dyn EventListener,
    account: AccountId,
    now: i64,
    config: SyncConfig,
    appended: &dyn CopiesAppended,
) -> Result<SaveReport, SyncError> {
    let (report, sent) = upload(store, session, listener, account, now, appended).await?;
    if let Some(folder) = sent {
        let mut syncer = FolderSyncer::new(store, session, listener, account, config);
        if let Err(e) = Box::pin(syncer.sync_changes(folder)).await {
            tracing::warn!(folder = folder.0, kind = ?e.kind(), "sync after saving a sent copy failed");
            if e.kind() == SyncErrorKind::Storage {
                return Err(e);
            }
        }
    }
    Ok(report)
}

/// [`save_sent_copies`] without the folder sync. Also returns the Sent
/// folder to sync, when a copy reached it and the connection held.
async fn upload(
    store: &Store,
    session: &mut Session,
    listener: &dyn EventListener,
    account: AccountId,
    now: i64,
    appended: &dyn CopiesAppended,
) -> Result<(SaveReport, Option<FolderId>), SyncError> {
    let mut report = SaveReport::default();
    let saved_before = record_appended(store, account, appended).await?;
    report.saved = saved_before;
    let found_sent = if saved_before > 0 {
        find_sent(store, account)?.map(|(id, _)| id)
    } else {
        None
    };
    let pending = store.pending_sent_copies(account, now)?;
    if pending.is_empty() {
        return Ok((report, found_sent));
    }
    let setting = store
        .save_sent_copy(account)?
        .ok_or(SyncError::UnknownFolder)?;
    let skip = match setting {
        SaveSentCopy::Never => true,
        SaveSentCopy::Always => false,
        SaveSentCopy::Auto => session.quirks().contains(&ServerQuirk::AutoSavesSent),
    };
    if skip {
        for m in &pending {
            store.set_sent_copy(m.id, SentCopy::Skipped)?;
        }
        report.skipped = pending.len();
        // `auto` skipped them because the server files its own copy: sync
        // Sent to show it. Under `never` there is no copy to show.
        let sent = match setting {
            SaveSentCopy::Auto => find_sent(store, account)?.map(|(id, _)| id),
            SaveSentCopy::Never | SaveSentCopy::Always => None,
        };
        return Ok((report, sent));
    }
    let Some((mut folder_id, mut folder)) = sent_folder(store, session, listener, account).await?
    else {
        defer_all(store, &pending, now)?;
        report.remaining = pending.len();
        return Ok((report, None));
    };
    let mut relisted = false;
    loop {
        match session.select(&folder).await {
            Ok(_) => break,
            // The Sent folder may be gone on the server (#1447). A new folder
            // list (read once) drops it and finds the Sent folder the server
            // lists now, renamed or another one, or creates one as a first
            // save does; that folder takes these copies. A list that can't
            // be read, or no Sent folder to be had, leaves them for later.
            Err(ImapError::CommandFailed) if !relisted => {
                relisted = true;
                if !crate::account::stored::relist_folders(store, session, account, listener)
                    .await?
                {
                    defer_all(store, &pending, now)?;
                    report.remaining = pending.len();
                    return Ok((report, None));
                }
                match sent_folder(store, session, listener, account).await? {
                    Some(found) if found.0 != folder_id || found.1 != folder => {
                        (folder_id, folder) = found;
                        continue;
                    }
                    // Still listed: the server refuses this folder itself.
                    Some(_) => {
                        mark_failed(store, &pending, &mut report)?;
                        return Ok((report, None));
                    }
                    None => {
                        defer_all(store, &pending, now)?;
                        report.remaining = pending.len();
                        return Ok((report, None));
                    }
                }
            }
            // Refused again, in the Sent folder found after the list.
            Err(ImapError::CommandFailed) => {
                mark_failed(store, &pending, &mut report)?;
                return Ok((report, None));
            }
            Err(ImapError::Store(e)) => return Err(SyncError::Store(e)),
            // Connection trouble: try again later.
            Err(_) => {
                defer_all(store, &pending, now)?;
                report.remaining = pending.len();
                return Ok((report, None));
            }
        }
    }
    let mut sent = found_sent;
    for (index, message) in pending.iter().enumerate() {
        match save_one(session, &folder, message).await {
            Ok(()) => {
                let saved = super::schedule::retrying("a Sent copy", || {
                    store.set_sent_copy(message.id, SentCopy::Saved)
                })
                .await;
                if let Err(e) = saved {
                    appended.remember(message.id);
                    return Err(SyncError::Store(e));
                }
                report.saved += 1;
                sent = Some(folder_id);
            }
            Err(error) if error.is_transient() => {
                defer_all(store, pending.get(index..).unwrap_or_default(), now)?;
                report.remaining = pending.len().saturating_sub(index);
                // The connection is likely gone: the sync would fail too.
                sent = None;
                break;
            }
            Err(mailcrane_imap::ChangeError::Imap(ImapError::Store(e))) => {
                return Err(SyncError::Store(e));
            }
            Err(_) => {
                store.set_sent_copy(message.id, SentCopy::Failed)?;
                tracing::warn!("copy of a sent message refused by the Sent folder");
                report.failed += 1;
            }
        }
    }
    Ok((report, sent))
}

/// Marks the account's copies `appended` remembers saved (#1996), each
/// tried as a new record is, and forgets each one recorded, deleted, or no
/// longer due (recorded by now, or its copy retried as failed). Another
/// account's are kept for its pass. Returns how many it marked.
async fn record_appended(
    store: &Store,
    account: AccountId,
    appended: &dyn CopiesAppended,
) -> Result<usize, SyncError> {
    let mut saved = 0;
    for id in appended.ids() {
        match store.get_outbox(id)? {
            Some(m) if m.sent_copy == SentCopy::Pending => {
                if m.account_id != account {
                    continue;
                }
                super::schedule::retrying("a Sent copy", || {
                    store.set_sent_copy(id, SentCopy::Saved)
                })
                .await?;
                saved += 1;
            }
            _ => {}
        }
        appended.forget(id);
    }
    Ok(saved)
}

/// Records `pending`'s copies as failed: the Sent folder refused them.
fn mark_failed(
    store: &Store,
    pending: &[OutboxMessage],
    report: &mut SaveReport,
) -> Result<(), SyncError> {
    for m in pending {
        store.set_sent_copy(m.id, SentCopy::Failed)?;
    }
    report.failed = pending.len();
    Ok(())
}

/// Appends one copy, unless it's there already (a retry after the copy was
/// appended but not recorded must not make a second one).
async fn save_one(
    session: &mut Session,
    folder: &str,
    message: &OutboxMessage,
) -> Result<(), mailcrane_imap::ChangeError> {
    let existing = match session
        .uid_search_message_id(&message.message_id_header)
        .await?
    {
        SearchAnswer::Hits(uids) => uids,
        // No answer the server had to send (#1924): append anyway. A second
        // Sent copy is only clutter; a missing one loses the user's record
        // of what was sent. The Message-ID is never logged.
        SearchAnswer::Unknown => {
            tracing::warn!(
                outbox = message.id.0,
                "the Sent copy search got no answer: appending anyway"
            );
            Vec::new()
        }
    };
    if existing.is_empty() {
        session
            .append(folder, AppendFlags::Seen, &message.raw)
            .await?;
    }
    Ok(())
}

fn defer_all(store: &Store, messages: &[OutboxMessage], now: i64) -> Result<(), SyncError> {
    for m in messages {
        let attempts = m.copy_attempts.saturating_add(1);
        store.defer_sent_copy(m.id, attempts, now.saturating_add(backoff_secs(attempts)))?;
    }
    Ok(())
}
