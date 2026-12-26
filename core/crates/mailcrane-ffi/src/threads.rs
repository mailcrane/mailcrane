//! Conversations for the apps (M4-02).

use crate::messages::MessageSummary;
use crate::sync::{failed, SyncFailure};
use mailcrane_core::events;
use mailcrane_core::threading;
use mailcrane_store::{FolderId, MessageId, Store, ThreadId, ThreadRead};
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

/// Most senders a conversation row names.
const MAX_PARTICIPANTS: usize = 4;

/// The labels for a conversation's (name, address) senders, newest first:
/// each one's name, or its address when the name is blank or a look-alike
/// of another organisation (#1466), without repeats, at most 4.
fn participant_labels(pairs: &[(Option<String>, Option<String>)]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (name, addr) in pairs {
        if out.len() >= MAX_PARTICIPANTS {
            break;
        }
        let label = crate::sender::sender_label(name.as_deref(), addr.as_deref());
        if !label.is_empty() && !out.contains(&label) {
            out.push(label);
        }
    }
    out
}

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
            participants: participant_labels(&t.participants),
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

/// Most messages a conversation read returns (#2905): any sender can grow a
/// thread with the same `References`, so it is never read in whole.
const MAX_THREAD_MESSAGES: u32 = 500;

/// Most unread messages older than the newest [`MAX_THREAD_MESSAGES`] a
/// conversation read also returns (#2905 review): the row counts them, so
/// they must be reachable, but a flood of unread ones still has a bound.
/// Older unread ones past it are left out until older messages page in
/// (#2931).
const MAX_OLDER: u32 = 250;

/// Most ids `keep_ids` is read with (#2905 review): as many as a read returns
/// with no kept ones, so a read is never more than twice that.
const MAX_KEEP: usize = (MAX_THREAD_MESSAGES + MAX_OLDER) as usize;

/// The newest [`MAX_THREAD_MESSAGES`] (500) messages of a conversation across
/// folders (Sent included, Trash and Spam left out), with the newest
/// [`MAX_OLDER`] (250) older unread ones, and the older ones in `keep_ids`
/// (the messages the screen shows, at most [`MAX_KEEP`]), oldest first. Newest by arrival
/// ([`MessageSummary::arrival`]), not by the `Date:` its sender wrote. Opened
/// from a conversation row of a Trash or Spam folder (`origin_folder_id`,
/// #2150), that folder's messages of it instead, as the row counted them. No
/// origin (the Unified Inbox, search), or one that isn't the thread account's
/// Trash or Spam, reads as before. A list of 500 or more may have left older
/// read ones out, and one holding 250 older unread ones older unread ones
/// too: the app says so.
/// Actions on the conversation row still act on all of its messages
/// (`apply_bulk_action`).
#[uniffi::export]
pub fn list_thread_messages(
    db_path: String,
    thread_id: i64,
    origin_folder_id: Option<i64>,
    keep_ids: Vec<i64>,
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
    let keep: Vec<MessageId> = keep_ids.into_iter().take(MAX_KEEP).map(MessageId).collect();
    let rows = store
        .thread_messages(
            ThreadId(thread_id),
            origin_folder_id.map(FolderId),
            ThreadRead {
                newest: MAX_THREAD_MESSAGES,
                older: MAX_OLDER,
                keep: &keep,
            },
        )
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
            attachment_names: None,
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
        let messages =
            list_thread_messages(path, threads[1].thread_id, None, Vec::new()).expect("messages");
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
        let messages = list_thread_messages(path, thread.0, None, Vec::new()).expect("messages");
        assert_eq!(
            messages.len(),
            2,
            "the archived reply is in the conversation"
        );
        assert!(messages.iter().any(|m| m.folder_id == archive.0));
    }

    /// #2150: a conversation held only in Trash opens from its Trash row with
    /// the messages the row counts; with no origin (the Unified Inbox, search)
    /// it reads as before, and an origin that is no folder reads as none.
    #[test]
    fn a_trash_conversation_reads_from_its_trash_row() {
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
        let trash = store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: "Trash".into(),
                display_name: "Trash".into(),
                delimiter: None,
                role: Some(mailcrane_store::FolderRole::Trash),
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder");
        let ids: Vec<i64> = [
            header(trash, 1, "a@x", "[]", "Plan"),
            header(trash, 2, "b@x", "[\"a@x\"]", "Re: Plan"),
            header(trash, 3, "c@x", "[\"a@x\", \"b@x\"]", "Re: Plan"),
        ]
        .iter()
        .map(|h| store.upsert_message_header(h).expect("m").0)
        .collect();
        drop(store);
        let threads = list_threads(path.clone(), trash.0, 0, 50).expect("threads");
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].message_count, 3);
        let thread = threads[0].thread_id;
        let shown: Vec<i64> = list_thread_messages(path.clone(), thread, Some(trash.0), Vec::new())
            .expect("messages")
            .iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(shown, ids, "oldest first, the three the row counts");
        assert!(list_thread_messages(path.clone(), thread, None, Vec::new())
            .expect("messages")
            .is_empty());
        assert!(
            list_thread_messages(path, thread, Some(987_654), Vec::new())
                .expect("a stale origin never fails the read")
                .is_empty()
        );
    }

    /// #1466: a sender whose name claims another organisation's address is
    /// named by the real address, once however often it wrote.
    #[test]
    fn a_look_alike_participant_shows_the_real_address() {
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
        let from = |m: NewMessageHeader, name: &str, addr: &str| NewMessageHeader {
            from_name: Some(name.into()),
            from_addr: Some(addr.into()),
            ..m
        };
        for (uid, id, refs, name, addr) in [
            (1, "a@x", "[]", "Ana", "ana@example.org"),
            (
                2,
                "b@x",
                "[\"a@x\"]",
                "security@yourbank.example",
                "x@attacker.example",
            ),
            (
                3,
                "c@x",
                "[\"a@x\",\"b@x\"]",
                "security@yourbank.example",
                "x@attacker.example",
            ),
            // A soft hyphen in the domain hides nothing (#1466 review).
            (
                4,
                "d@x",
                "[\"a@x\",\"b@x\",\"c@x\"]",
                "security@your\u{AD}bank.example",
                "y@attacker.example",
            ),
        ] {
            let m = from(header(folder, uid, id, refs, "Plan"), name, addr);
            store.upsert_message_header(&m).expect("m");
        }
        drop(store);
        let threads = list_threads(path, folder.0, 0, 50).expect("threads");
        assert_eq!(threads.len(), 1);
        assert_eq!(
            threads[0].participants,
            ["y@attacker.example", "x@attacker.example", "Ana"]
        );
    }

    #[test]
    fn participant_labels_keep_four_distinct() {
        let pair = |n: &str, a: &str| (Some(n.to_owned()), Some(a.to_owned()));
        let pairs = [
            pair("Ana", "ana@example.org"),
            pair("Ana", "ana@example.net"),
            pair("", "bo@example.org"),
            (None, None),
            pair("Cy", "cy@example.org"),
            pair("Di", "di@example.org"),
            pair("Ed", "ed@example.org"),
        ];
        assert_eq!(
            participant_labels(&pairs),
            ["Ana", "bo@example.org", "Cy", "Di"]
        );
        // #1466 review: eight newest replies from one name at plus
        // addresses still leave room for the older people.
        let mut pairs: Vec<_> = (1..=8)
            .map(|i| pair("Support", &format!("support+{i}@example.org")))
            .collect();
        pairs.push(pair("Bob", "bob@example.org"));
        pairs.push(pair("Cy", "cy@example.org"));
        assert_eq!(participant_labels(&pairs), ["Support", "Bob", "Cy"]);
    }

    /// #2905: a conversation of `n` read messages in one account's Inbox
    /// (dated and arrived 1..=n, all with the same `References`), with a
    /// Trash folder; the
    /// database path, the Inbox, the thread and the ids oldest first.
    fn flood(dir: &tempfile::TempDir, n: u32) -> (String, FolderId, ThreadId, Vec<i64>) {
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
        let folder = |name: &str, role| {
            store
                .upsert_folder(&NewFolder {
                    account_id: account,
                    remote_name: name.into(),
                    display_name: name.into(),
                    delimiter: None,
                    role,
                    uidvalidity: None,
                    uidnext: None,
                    highestmodseq: None,
                    is_subscribed: true,
                    selectable: true,
                    virtual_role: None,
                })
                .expect("folder")
        };
        let inbox = folder("INBOX", Some(mailcrane_store::FolderRole::Inbox));
        folder("Trash", Some(mailcrane_store::FolderRole::Trash));
        let thread = store.create_thread(account, "Flood", 1).expect("thread");
        let ids = store
            .in_transaction(|s| {
                (1..=n)
                    .map(|uid| {
                        let mut h = header(
                            inbox,
                            uid,
                            &format!("m{uid}@example.org"),
                            "[\"root@example.org\"]",
                            "Re: Flood",
                        );
                        h.date = i64::from(uid);
                        h.internal_date = h.date;
                        // Read, so only the newest 500 come (#2905 review:
                        // older unread ones would come too).
                        h.flags.seen = true;
                        // No Message-ID: a row with one inserts slower the
                        // more the folder holds (minutes for 20,000 in debug).
                        h.message_id_header = None;
                        let id = s.upsert_message_header(&h)?;
                        s.set_message_thread(id, thread, "flood", 0, h.date)?;
                        Ok(id.0)
                    })
                    .collect()
            })
            .expect("messages");
        (path, inbox, thread, ids)
    }

    /// #2905: 501 messages read as the newest 500, oldest first, and a Delete
    /// of the conversation row still moves all 501 to Trash.
    #[test]
    fn a_conversation_over_the_cap_reads_500_and_acts_on_all() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, inbox, thread, ids) = flood(&dir, 501);
        let shown: Vec<i64> = list_thread_messages(path.clone(), thread.0, None, Vec::new())
            .expect("messages")
            .iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(shown, ids[1..], "the newest 500, oldest first");

        struct Quiet;
        impl crate::sync::CoreEventListener for Quiet {
            fn on_event(&self, _event: crate::sync::CoreEvent) {}
        }
        let engine = crate::sync::SyncEngine::new(path.clone(), std::sync::Arc::new(Quiet));
        let applied = engine
            .apply_bulk_action(
                crate::actions::BulkSelection {
                    message_ids: Vec::new(),
                    folder_id: inbox.0,
                    thread_ids: vec![thread.0],
                },
                crate::actions::MessageAction::Delete,
            )
            .expect("deletes");
        assert_eq!(
            applied.message_ids.len(),
            501,
            "every message, not the 500 shown"
        );
        let mut changed = applied.message_ids;
        changed.sort_unstable();
        assert_eq!(changed, ids, "the oldest, not shown, too");
        let store = Store::open(&path).expect("store");
        assert!(
            store
                .thread_message_ids_in_folder(inbox, thread)
                .expect("inbox")
                .is_empty(),
            "none is left in the Inbox"
        );
        drop(store);
        assert!(
            list_thread_messages(path, thread.0, None, Vec::new())
                .expect("messages")
                .is_empty(),
            "all went to Trash, which the read leaves out"
        );
    }

    /// #2905 review: each message crosses with when it arrived, the order the
    /// read picks its newest by: the server's arrival time, else `Date:`.
    #[test]
    fn a_message_crosses_with_its_arrival() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, inbox, thread, _) = flood(&dir, 2);
        let store = Store::open(&path).expect("store");
        let mut h = header(
            inbox,
            10,
            "late@example.org",
            "[\"root@example.org\"]",
            "Re: Flood",
        );
        h.date = 5;
        h.internal_date = 9_000;
        let dated_early = store.upsert_message_header(&h).expect("header");
        store
            .set_message_thread(dated_early, thread, "flood", 0, h.date)
            .expect("thread");
        let mut h = header(
            inbox,
            11,
            "unknown@example.org",
            "[\"root@example.org\"]",
            "Re: Flood",
        );
        h.date = 7;
        h.internal_date = 0;
        let no_arrival = store.upsert_message_header(&h).expect("header");
        store
            .set_message_thread(no_arrival, thread, "flood", 0, h.date)
            .expect("thread");
        drop(store);
        let read = list_thread_messages(path, thread.0, None, Vec::new()).expect("messages");
        let arrival = |id: MessageId| {
            read.iter()
                .find(|m| m.id == id.0)
                .map(|m| (m.date, m.arrival))
        };
        assert_eq!(arrival(dated_early), Some((5, 9_000)));
        assert_eq!(arrival(no_arrival), Some((7, 7)));
    }

    /// #2905: a 20,000-message conversation crosses the FFI as 500 rows.
    #[test]
    fn a_20000_message_conversation_crosses_as_500() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (path, _, thread, ids) = flood(&dir, 20_000);
        let shown: Vec<i64> = list_thread_messages(path, thread.0, None, Vec::new())
            .expect("messages")
            .iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(shown.len(), 500);
        assert_eq!(shown, ids[ids.len() - 500..]);
    }
}
