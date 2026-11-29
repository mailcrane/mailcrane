//! Conversations for the apps (M4-02).

use crate::messages::MessageSummary;
use crate::sync::{failed, SyncFailure};
use mailcrane_core::events;
use mailcrane_core::threading;
use mailcrane_store::{FolderId, Store, ThreadId};
use std::collections::HashMap;

/// One row of the conversation list.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ThreadSummary {
    pub thread_id: i64,
    /// The subject of the newest message in the folder.
    pub subject: String,
    /// Senders, newest first, without repeats (at most 4).
    pub participants: Vec<String>,
    /// Messages of the conversation in this folder.
    pub message_count: u32,
    pub unread_count: u32,
    /// Newest date, unix seconds.
    pub last_date: i64,
    pub has_attachments: bool,
    pub is_flagged: bool,
    /// The newest message in the folder.
    pub newest_message_id: i64,
    /// The colour flags of its messages here, each once (#262).
    #[uniffi(default = [])]
    pub colour_flags: Vec<crate::actions::ColourFlag>,
    /// The colour flags every one of its messages here has (#944 review): the
    /// ones ticked when it is selected.
    #[uniffi(default = [])]
    pub colour_flags_on_all: Vec<crate::actions::ColourFlag>,
}

/// Most rows returned at once.
const MAX_THREADS: u32 = 500;

/// The conversations with messages in `folder_id`, newest first, at most
/// `limit` (capped at 500) after skipping `offset`. Messages not yet put in
/// a conversation are threaded first. Reads only the database.
#[uniffi::export]
pub fn list_threads(
    db_path: String,
    folder_id: i64,
    offset: u32,
    limit: u32,
) -> Result<Vec<ThreadSummary>, SyncFailure> {
    let storage = store_failure;
    let store = Store::open(&db_path).map_err(storage)?;
    // Mail stored before threading existed, or by a sync that was cut off.
    threading::assign_new(&store, None).map_err(storage)?;
    let rows = store
        .list_threads(FolderId(folder_id), offset, limit.min(MAX_THREADS))
        .map_err(storage)?;
    Ok(rows
        .into_iter()
        .map(|t| ThreadSummary {
            thread_id: t.thread_id.0,
            subject: crate::messages::display_line(&t.subject),
            participants: t
                .participants
                .iter()
                .map(|p| crate::messages::display_line(p))
                .collect(),
            message_count: t.message_count,
            unread_count: t.unread_count,
            last_date: t.last_date,
            has_attachments: t.has_attachments,
            is_flagged: t.is_flagged,
            newest_message_id: t.newest_message_id.0,
            colour_flags: crate::actions::ColourFlag::union_of(&t.keywords_json),
            colour_flags_on_all: crate::actions::ColourFlag::on_every(&t.keywords_json),
        })
        .collect())
}

/// Every message of a conversation across folders (Sent included, Trash and
/// Spam left out), oldest first.
#[uniffi::export]
pub fn list_thread_messages(
    db_path: String,
    thread_id: i64,
) -> Result<Vec<MessageSummary>, SyncFailure> {
    let storage = store_failure;
    let store = Store::open(&db_path).map_err(storage)?;
    // As list_threads: a member stored by a sync that hasn't threaded it yet
    // isn't missed (#745). Best effort: a busy or failed threading write (a
    // sync holding the lock) still reads what is stored, never fails the read,
    // which would empty an open conversation (#785 review).
    if let Err(e) = threading::assign_new(&store, None) {
        tracing::warn!(error = %e, "threading before reading a conversation failed");
    }
    let rows = store
        .thread_messages(ThreadId(thread_id))
        .map_err(storage)?;
    // Each message's account, from its folder (#571): a conversation's actions (move's folder
    // picker) need it. One lookup per folder.
    let mut accounts: HashMap<i64, i64> = HashMap::new();
    rows.into_iter()
        .map(|header| {
            let mut summary = MessageSummary::from(header);
            let account = match accounts.get(&summary.folder_id) {
                Some(account) => *account,
                None => {
                    let account = store
                        .get_folder(FolderId(summary.folder_id))
                        .map_err(storage)?
                        .map_or(0, |folder| folder.details.account_id.0);
                    accounts.insert(summary.folder_id, account);
                    account
                }
            };
            summary.account_id = account;
            Ok(summary)
        })
        .collect()
}

/// A store error as the app hears it: a database held by another connection
/// (a sync writing) is `Busy`, a passing state the app treats as such, not a
/// storage failure (#798 review).
fn store_failure(e: mailcrane_store::StoreError) -> SyncFailure {
    if e.is_busy() {
        failed(events::SyncErrorKind::Busy)
    } else {
        failed(events::SyncErrorKind::Storage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{Flags, NewAccount, NewFolder, NewMessageHeader, Security};

    fn header(folder: FolderId, uid: u32, id: &str, refs: &str, subject: &str) -> NewMessageHeader {
        NewMessageHeader {
            folder_id: folder,
            uid,
            message_id_header: Some(id.into()),
            in_reply_to: None,
            references_json: refs.into(),
            thread_id: None,
            subject: subject.into(),
            from_name: Some(format!("P{uid}")),
            from_addr: Some(format!("p{uid}@example.net")),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_000 + i64::from(uid),
            internal_date: 1_000,
            size: 1,
            flags: Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
        }
    }

    #[test]
    fn existing_mail_is_threaded_when_listed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "A".into(),
                email: "a@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "a@example.org".into(),
            })
            .expect("account");
        let folder = store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: "INBOX".into(),
                display_name: "Inbox".into(),
                delimiter: None,
                role: None,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        store
            .upsert_message_header(&header(folder, 1, "a@x", "[]", "Plan"))
            .expect("m");
        store
            .upsert_message_header(&header(folder, 2, "b@x", "[\"a@x\"]", "Re: Plan"))
            .expect("m");
        store
            .upsert_message_header(&header(folder, 3, "c@x", "[]", "Other"))
            .expect("m");
        drop(store);
        let threads = list_threads(path.clone(), folder.0, 0, 50).expect("threads");
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].subject, "Other");
        assert_eq!(threads[1].message_count, 2);
        assert_eq!(threads[1].participants, ["P2", "P1"]);
        let messages = list_thread_messages(path, threads[1].thread_id).expect("messages");
        assert_eq!(messages.len(), 2);
        // #571: each message carries its real account and folder, for the conversation's actions.
        for message in &messages {
            assert_eq!(message.account_id, account.0);
            assert_eq!(message.folder_id, folder.0);
        }
    }
    /// #745: a sync stores a member in another folder (an archived copy) and
    /// announces it before threading it. Reading the conversation then still
    /// includes it, as list_threads would.
    #[test]
    fn a_member_not_threaded_yet_is_in_its_conversation() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("m.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let account = store
            .insert_account(&NewAccount {
                display_name: "A".into(),
                email: "a@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "a@example.org".into(),
            })
            .expect("account");
        let folder = |name: &str| {
            store
                .upsert_folder(&NewFolder {
                    account_id: account,
                    remote_name: name.into(),
                    display_name: name.into(),
                    delimiter: None,
                    role: None,
                    uidvalidity: None,
                    uidnext: None,
                    highestmodseq: None,
                    is_subscribed: true,
                    selectable: true,
                    virtual_role: None,
                })
                .expect("folder")
        };
        let inbox = folder("INBOX");
        let archive = folder("Archive");
        store
            .upsert_message_header(&header(inbox, 1, "a@x", "[]", "Plan"))
            .expect("m");
        threading::assign_new(&store, None).expect("thread");
        let thread = store
            .list_threads(inbox, 0, 10)
            .expect("threads")
            .first()
            .map(|t| t.thread_id)
            .expect("one thread");
        // Stored by the Archive sync, not threaded yet.
        store
            .upsert_message_header(&header(archive, 7, "b@x", "[\"a@x\"]", "Re: Plan"))
            .expect("m");
        drop(store);
        let messages = list_thread_messages(path, thread.0).expect("messages");
        assert_eq!(
            messages.len(),
            2,
            "the archived reply is in the conversation"
        );
        assert!(messages.iter().any(|m| m.folder_id == archive.0));
    }
}
