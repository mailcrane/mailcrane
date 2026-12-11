//! #1447: a folder deleted on the server while the app shows it. The sync,
//! the "load older" page and opening a message in it re-read the folder
//! list when the server refuses its `SELECT`, so the folder leaves the app
//! at once; a `NO` for a folder the server still lists changes nothing.
//! Against the testkit's fake IMAP.

use super::prefetch_tests::{imap_engine_with, raws, runtime_for_fakes};
use super::tests::Collect;
use super::*;
use crate::secrets::SecretStoreLease;
use mailcrane_store::NewFolder;
use mailcrane_testkit::{FakeImap, Fault};

/// The stored folders' server names, sorted.
fn stored_names(path: &str, account: AccountId) -> Vec<String> {
    let mut names: Vec<String> = Store::open(path)
        .expect("store")
        .list_folders(account)
        .expect("folders")
        .into_iter()
        .map(|f| f.details.remote_name)
        .collect();
    names.sort();
    names
}

/// The server's own folder list, sorted: the oracle.
fn server_names(runtime: &tokio::runtime::Runtime, imap: &FakeImap) -> Vec<String> {
    let mut names = runtime.block_on(imap.mailbox().folder_names());
    names.sort();
    names
}

fn folder_id(path: &str, account: AccountId, name: &str) -> FolderId {
    Store::open(path)
        .expect("store")
        .list_folders(account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.remote_name == name)
        .map(|f| f.id)
        .expect("folder")
}

fn not_found() -> SyncFailure {
    SyncFailure::Failed {
        kind: SyncErrorKind::NotFound,
    }
}

/// An engine for an account with an Inbox and `Work` (3 messages), both
/// listed and `Work` synced. The lease comes first, so it is dropped last
/// (#1927).
fn with_work(
    runtime: &tokio::runtime::Runtime,
) -> (
    SecretStoreLease,
    FakeImap,
    tempfile::TempDir,
    Arc<SyncEngine>,
    String,
    AccountId,
    FolderId,
    Arc<Collect>,
) {
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(2))
            .folder("Work", raws(3))
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let events = Arc::new(Collect::default());
    let (lease, engine, path, inbox) = imap_engine_with(&dir, &imap, events.clone());
    let account = engine.folder_account(inbox).expect("account");
    engine.refresh_folders(account.0).expect("folders");
    let work = folder_id(&path, account, "Work");
    assert_eq!(engine.sync_folder(work.0), Ok(3));
    // Only what follows the server's delete counts.
    events.0.lock().expect("events").clear();
    (lease, imap, dir, engine, path, account, work, events)
}

fn folder_changed(events: &Collect, folder: FolderId) -> usize {
    events
        .0
        .lock()
        .expect("events")
        .iter()
        .filter(|e| {
            **e == CoreEvent::FolderChanged {
                folder_id: folder.0,
            }
        })
        .count()
}

#[test]
fn sync_of_a_folder_deleted_on_the_server_removes_it() {
    let runtime = runtime_for_fakes();
    let (_lease, imap, _dir, engine, path, account, work, events) = with_work(&runtime);
    runtime.block_on(imap.mailbox().delete_folder("Work"));

    assert_eq!(engine.sync_folder(work.0), Err(not_found()));
    // The store matches the server's own LIST.
    assert_eq!(stored_names(&path, account), server_names(&runtime, &imap));
    assert_eq!(stored_names(&path, account), ["INBOX"]);
    let store = Store::open(&path).expect("store");
    assert!(store.get_folder(work).expect("read").is_none());
    assert!(store.list_messages(work, 100, 0).expect("list").is_empty());
    assert_eq!(folder_changed(&events, work), 1);
}

#[test]
fn load_older_in_a_folder_deleted_on_the_server_removes_it() {
    let runtime = runtime_for_fakes();
    let (_lease, imap, _dir, engine, path, account, work, events) = with_work(&runtime);
    runtime.block_on(imap.mailbox().delete_folder("Work"));

    assert_eq!(engine.load_older(work.0, 50), Err(not_found()));
    assert_eq!(stored_names(&path, account), ["INBOX"]);
    assert_eq!(folder_changed(&events, work), 1);
}

#[test]
fn opening_a_message_in_a_folder_deleted_on_the_server_removes_it() {
    let runtime = runtime_for_fakes();
    let (_lease, imap, _dir, engine, path, account, work, events) = with_work(&runtime);
    let message = Store::open(&path)
        .expect("store")
        .list_messages(work, 1, 0)
        .expect("list")[0]
        .id;
    runtime.block_on(imap.mailbox().delete_folder("Work"));

    // Opening writes nothing but the body (#294, #1026): the message is
    // gone, and its folder comes back for the app to sync in the background.
    let followed = engine.fetch_body_following(message.0).expect("open");
    assert_eq!(followed.failure, Some(SyncErrorKind::MessageGone));
    assert_eq!(followed.stale_folders, [work.0]);
    assert_eq!(stored_names(&path, account), ["INBOX", "Work"]);
    assert_eq!(folder_changed(&events, work), 0);

    // That sync reads the folder list, which removes the folder.
    assert_eq!(engine.sync_folder(work.0), Err(not_found()));
    assert_eq!(stored_names(&path, account), ["INBOX"]);
    assert_eq!(folder_changed(&events, work), 1);
}

#[test]
fn refused_select_of_a_listed_folder_keeps_it() {
    // `[Gmail]` is listed (as `\Noselect`) and its SELECT is refused; the
    // row says it can be selected, as one saved before the server changed it.
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(1))
            .noselect("Parent")
            .folder("Parent/Child", raws(1))
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let events = Arc::new(Collect::default());
    let (_lease, engine, path, inbox) = imap_engine_with(&dir, &imap, events.clone());
    let account = engine.folder_account(inbox).expect("account");
    let parent = stored_folder(&path, account, "Parent");

    assert_eq!(
        engine.sync_folder(parent.0),
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::Protocol
        })
    );
    let store = Store::open(&path).expect("store");
    assert!(store.get_folder(parent).expect("read").is_some(), "kept");
    assert_eq!(folder_changed(&events, parent), 0);
}

#[test]
fn refused_select_of_the_inbox_keeps_it() {
    // The server refuses the Inbox's SELECT but still lists it: the list
    // read never removes the Inbox for that.
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(1))
            .fault(Fault::RefuseCommand {
                folder: None,
                // Every command naming the Inbox (SELECT, EXAMINE); LIST
                // names no folder.
                text: "INBOX".into(),
            })
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let events = Arc::new(Collect::default());
    let (_lease, engine, path, inbox) = imap_engine_with(&dir, &imap, events.clone());
    let account = engine.folder_account(inbox).expect("account");

    assert_eq!(
        engine.sync_folder(inbox.0),
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::Protocol
        })
    );
    assert_eq!(stored_names(&path, account), ["INBOX"]);
    assert_eq!(folder_changed(&events, inbox), 0);
}

#[test]
fn a_failed_folder_list_keeps_the_folder() {
    // `Work` is stored but gone from the server, and the LIST after the
    // refused SELECT fails: the folder stays and the sync's own error comes
    // back. Never remove on a failed LIST.
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(1))
            .fault(Fault::MalformedReplyOnce("LIST".into()))
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let events = Arc::new(Collect::default());
    let (_lease, engine, path, inbox) = imap_engine_with(&dir, &imap, events.clone());
    let account = engine.folder_account(inbox).expect("account");
    let work = stored_folder(&path, account, "Work");

    assert_eq!(
        engine.sync_folder(work.0),
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::Protocol
        })
    );
    assert!(stored_names(&path, account).contains(&"Work".to_owned()));
    assert_eq!(folder_changed(&events, work), 0);
}

/// Stores a selectable folder row `name` for `account`, whatever the server lists.
fn stored_folder(path: &str, account: AccountId, name: &str) -> FolderId {
    Store::open(path)
        .expect("store")
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: name.into(),
            display_name: name.into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder")
}

#[test]
fn opening_a_message_in_a_standard_folder_renamed_on_the_server_keeps_a_retry() {
    // Sent renamed to `Sent Items` on the server: the old name is gone, but
    // the newly listed folder has its role, so the next folder list renames
    // the row and keeps its messages. Opening a message there isn't "moved
    // or deleted" (#1447 self-review).
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(1))
            .folder("Sent", raws(1))
            .special_use("Sent", "\\Sent")
            .special_use("Sent Items", "\\Sent")
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let events = Arc::new(Collect::default());
    let (_lease, engine, path, inbox) = imap_engine_with(&dir, &imap, events.clone());
    let account = engine.folder_account(inbox).expect("account");
    engine.refresh_folders(account.0).expect("folders");
    let sent = folder_id(&path, account, "Sent");
    let message = Store::open(&path)
        .expect("store")
        .upsert_message_header(&mailcrane_store::NewMessageHeader {
            folder_id: sent,
            uid: 1,
            message_id_header: Some("<sent-1@example.org>".into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Sent".into(),
            from_name: None,
            from_addr: Some("alice@example.org".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_790_000_000,
            internal_date: 1_790_000_000,
            size: 10,
            flags: mailcrane_store::Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("message");
    runtime.block_on(async {
        imap.mailbox().delete_folder("Sent").await;
        imap.mailbox().create_folder("Sent Items").await;
    });

    assert_eq!(
        engine.fetch_body_following(message.0),
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::Protocol
        })
    );
    assert_eq!(folder_changed(&events, sent), 0);
    // The open saved no list; the next one renames the row, same id.
    engine.refresh_folders(account.0).expect("folders");
    assert_eq!(folder_id(&path, account, "Sent Items"), sent);
}

#[test]
fn opening_a_message_in_a_folder_refused_for_now_keeps_a_retry() {
    // The server still lists `Work` but refuses to select it for now
    // (`NO [UNAVAILABLE]`, RFC 5530 §3): the message isn't gone, so the open
    // fails with an error the app offers Retry for, not "moved or deleted"
    // (#1447 review).
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(1))
            .folder("Work", raws(1))
            .fault(Fault::RefuseCommandWithCode {
                // SELECT and EXAMINE of `Work`; LIST names no folder.
                text: "WORK".into(),
                code: "UNAVAILABLE".into(),
            })
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let events = Arc::new(Collect::default());
    let (_lease, engine, path, inbox) = imap_engine_with(&dir, &imap, events.clone());
    let account = engine.folder_account(inbox).expect("account");
    engine.refresh_folders(account.0).expect("folders");
    let work = folder_id(&path, account, "Work");
    let message = Store::open(&path)
        .expect("store")
        .upsert_message_header(&mailcrane_store::NewMessageHeader {
            folder_id: work,
            uid: 1,
            message_id_header: Some("<work-1@example.org>".into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Work".into(),
            from_name: None,
            from_addr: Some("bob@example.org".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_790_000_000,
            internal_date: 1_790_000_000,
            size: 10,
            flags: mailcrane_store::Flags::default(),
            keywords_json: "[]".into(),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("message");

    assert_eq!(
        engine.fetch_body_following(message.0),
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::Protocol
        })
    );
    assert_eq!(stored_names(&path, account), ["INBOX", "Work"]);
    assert_eq!(folder_changed(&events, work), 0);
    // A sync of it is refused the same way and keeps it too.
    assert_eq!(
        engine.sync_folder(work.0),
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::Protocol
        })
    );
    assert_eq!(stored_names(&path, account), ["INBOX", "Work"]);
}
