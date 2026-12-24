//! Initial sync against the testkit's fake IMAP server. Never a real mailbox.

use super::{FailureLog, FolderSyncer, SyncConfig, SyncError};
use crate::events::{CoreEvent, EventListener, SyncErrorKind};
use mailcrane_imap::{ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{
    AccountId, BodyFiles, BodyState, FolderId, FolderRole, MessageId, NewAccount, NewFolder,
    RowIdentity, Security, Store, VirtualRole,
};
use mailcrane_testkit::{FakeImap, Fault};
use std::sync::Mutex;
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";

#[derive(Default)]
struct Events(Mutex<Vec<CoreEvent>>);

impl EventListener for Events {
    fn on_event(&self, event: CoreEvent) {
        if let Ok(mut events) = self.0.lock() {
            events.push(event);
        }
    }
}

impl Events {
    fn all(&self) -> Vec<CoreEvent> {
        self.0.lock().expect("lock").clone()
    }
    fn messages_changed(&self) -> usize {
        self.all()
            .iter()
            .filter(|e| matches!(e, CoreEvent::MessagesChanged { .. }))
            .count()
    }
}

fn raws(count: usize) -> Vec<Vec<u8>> {
    (1..=count)
        .map(|n| {
            format!("From: alice@example.org\r\nSubject: Message {n}\r\n\r\nBody {n}\r\n")
                .into_bytes()
        })
        .collect()
}

async fn fake(messages: Vec<Vec<u8>>, faults: &[Fault]) -> FakeImap {
    let mut builder = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", messages);
    for fault in faults {
        builder = builder.fault(fault.clone());
    }
    builder.start().await.expect("fake imap starts")
}

async fn connect(imap: &FakeImap) -> Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = Duration::from_millis(500);
    Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects")
}

fn setup() -> (Store, AccountId, FolderId) {
    setup_in(Store::open_in_memory().expect("store"))
}

/// [`setup_synced`] on a file, so a test can make SQLite reuse a deleted
/// row's id as it did before migration 0027 ([`forget_deleted_ids`]): the
/// guards #503 added still matter for ids reused before the upgrade.
fn setup_reusing() -> (tempfile::TempDir, Store, AccountId, FolderId) {
    let (dir, store, account, folder) = setup_reusing_unsynced();
    store
        .reset_folder_reporting(folder, UV, 1)
        .expect("uidvalidity");
    (dir, store, account, folder)
}

/// [`setup`] on a file, for [`forget_deleted_ids`], with no IMAP folder
/// state: for a JMAP test (#658 review).
fn setup_reusing_unsynced() -> (tempfile::TempDir, Store, AccountId, FolderId) {
    let dir = tempfile::tempdir().expect("dir");
    let (store, account, folder) = setup_in(Store::open(dir.path().join("m.db")).expect("store"));
    (dir, store, account, folder)
}

/// Makes the next message row take the highest deleted id again, as a plain
/// INTEGER PRIMARY KEY did before migration 0027 (#631).
fn forget_deleted_ids(dir: &tempfile::TempDir) {
    let conn = rusqlite::Connection::open(dir.path().join("m.db")).expect("open");
    conn.execute(
        "UPDATE sqlite_sequence SET seq = (SELECT coalesce(max(id), 0) FROM messages)          WHERE name = 'messages'",
        [],
    )
    .expect("sequence");
}

fn setup_in(store: Store) -> (Store, AccountId, FolderId) {
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: USER.into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: USER.into(),
        })
        .expect("account");
    let folder = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "INBOX".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    (store, account, folder)
}

fn range(from: u32, to: u32) -> Vec<u32> {
    (from..=to).collect()
}

#[tokio::test]
async fn first_sync_stores_newest_200_and_load_older_adds_the_next_200() {
    let imap = fake(raws(500), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    );

    assert_eq!(syncer.sync_folder(folder).await.expect("syncs"), 200);
    assert_eq!(store.list_uids(folder).expect("uids"), range(301, 500));
    // 200 headers in batches of 50: at least one event per batch.
    assert!(events.messages_changed() >= 4);
    let stored = store.get_folder(folder).expect("folder").expect("exists");
    assert_eq!(stored.details.uidvalidity, Some(1));
    assert_eq!(stored.details.uidnext, Some(501));

    // Envelope data is decoded into the row.
    let page = store.list_messages(folder, 1000, 0).expect("page");
    let newest = page.iter().find(|m| m.details.uid == 500).expect("uid 500");
    assert_eq!(newest.details.subject, "Message 500");
    assert_eq!(
        newest.details.from_addr.as_deref(),
        Some("alice@example.org")
    );
    assert_eq!(
        newest.details.size,
        i64::try_from(raws(500)[499].len()).expect("size")
    );

    assert_eq!(syncer.load_older(folder, 200).await.expect("older"), 200);
    let uids = store.list_uids(folder).expect("uids");
    assert_eq!(uids, range(101, 500));
    let unique: std::collections::HashSet<_> = uids.iter().collect();
    assert_eq!(unique.len(), uids.len());
    assert_eq!(
        store.list_messages(folder, 1000, 0).expect("all").len(),
        400
    );
}

#[tokio::test]
async fn a_dropped_connection_keeps_finished_batches_and_a_rerun_completes() {
    let (store, account, folder) = setup();
    let events = Events::default();
    {
        // Commands: CAPABILITY, AUTHENTICATE, CAPABILITY, SELECT, SEARCH,
        // FETCH (batch 1), FETCH (batch 2): the connection drops on the 7th.
        let imap = fake(raws(500), &[Fault::DropAfterCommands(7)]).await;
        let mut session = connect(&imap).await;
        let mut syncer = FolderSyncer::new(
            &store,
            &mut session,
            &events,
            account,
            SyncConfig::default(),
        );
        assert!(syncer.sync_folder(folder).await.is_err());
    }
    // Exactly the first batch (the newest 50) is stored, nothing partial.
    assert_eq!(store.list_uids(folder).expect("uids"), range(451, 500));
    assert!(events.all().iter().any(|e| matches!(
        e,
        CoreEvent::SyncError {
            kind: SyncErrorKind::Network | SyncErrorKind::Timeout,
            ..
        }
    )));

    let imap = fake(raws(500), &[]).await;
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    );
    assert_eq!(syncer.sync_folder(folder).await.expect("completes"), 150);
    assert_eq!(store.list_uids(folder).expect("uids"), range(301, 500));
}

#[tokio::test]
async fn changed_uidvalidity_clears_and_refetches_the_folder() {
    let imap = fake(raws(40), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    );
    syncer.sync_folder(folder).await.expect("syncs");
    assert_eq!(store.list_uids(folder).expect("uids"), range(1, 40));

    // The server renumbers: new UIDVALIDITY, and UIDs start again from 1.
    imap.mailbox().set_uidvalidity(2);
    imap.mailbox().replace_folder("INBOX", raws(5)).await;
    let before = events.all().len();
    syncer.sync_folder(folder).await.expect("resyncs");

    assert_eq!(store.list_uids(folder).expect("uids"), range(1, 5));
    let subjects: Vec<String> = store
        .list_messages(folder, 10, 0)
        .expect("page")
        .into_iter()
        .map(|m| m.details.subject)
        .collect();
    assert_eq!(subjects.len(), 5);
    let stored = store.get_folder(folder).expect("folder").expect("exists");
    assert_eq!(stored.details.uidvalidity, Some(2));
    assert!(events
        .all()
        .iter()
        .skip(before)
        .any(|e| matches!(e, CoreEvent::FolderChanged { .. })));
}

#[tokio::test]
async fn a_message_with_a_malformed_envelope_is_skipped_and_the_rest_stored() {
    let imap = fake(raws(5), &[]).await;
    imap.mailbox().corrupt_envelope("INBOX", 3).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    );
    assert_eq!(syncer.sync_folder(folder).await.expect("syncs"), 4);
    assert_eq!(store.list_uids(folder).expect("uids"), [1, 2, 4, 5]);
    assert!(!events
        .all()
        .iter()
        .any(|e| matches!(e, CoreEvent::SyncError { .. })));
}

fn message_with_attachment() -> Vec<u8> {
    b"From: alice@example.org\r\nSubject: Report\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n\
--b1\r\nContent-Type: text/plain\r\n\r\nPlease see the attached report.\r\n\
--b1\r\nContent-Type: application/pdf; name=\"a.pdf\"\r\n\
Content-Disposition: attachment; filename=\"a.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nSGVsbG8=\r\n--b1--\r\n"
        .to_vec()
}

#[tokio::test]
async fn fetch_body_stores_raw_snippet_and_attachments_without_setting_seen() {
    let mut messages = raws(2);
    messages.push(message_with_attachment());
    let imap = fake(messages.clone(), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    );
    syncer.sync_folder(folder).await.expect("syncs");

    let header = store
        .list_messages(folder, 10, 0)
        .expect("page")
        .into_iter()
        .find(|m| m.details.uid == 3)
        .expect("message 3");
    assert_eq!(header.body_state, BodyState::None);
    // The list already knows there is an attachment, from BODYSTRUCTURE.
    assert!(header.details.has_attachments);

    syncer.fetch_body(header.id).await.expect("fetches");
    let stored = store
        .get_message_header(header.id)
        .expect("get")
        .expect("exists");
    assert_eq!(stored.body_state, BodyState::Fetched);
    assert!(stored
        .details
        .snippet
        .starts_with("Please see the attached report."));
    assert_eq!(
        store.get_body(header.id).expect("body"),
        messages.get(2).cloned()
    );
    let attachments = store.list_attachments(header.id).expect("attachments");
    assert_eq!(attachments.len(), 1);
    assert_eq!(
        attachments
            .first()
            .and_then(|a| a.details.filename.as_deref()),
        Some("a.pdf")
    );
    // The server's flag state is unchanged: opening did not set \Seen.
    assert_eq!(imap.mailbox().flags("INBOX", 3).await, Some(Vec::new()));

    // A second call uses the cache and does not duplicate attachments.
    syncer.fetch_body(header.id).await.expect("cached");
    assert_eq!(
        store
            .list_attachments(header.id)
            .expect("attachments")
            .len(),
        1
    );
}

#[tokio::test]
async fn a_body_answered_nil_is_no_body_not_gone_or_a_timeout() {
    // #2466: `BODY[] NIL` is no body, not a message that is gone; #2478:
    // nor a timeout, which it isn't.
    let imap = fake(raws(2), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    );
    syncer.sync_folder(folder).await.expect("syncs");
    let header = store
        .list_messages(folder, 10, 0)
        .expect("page")
        .into_iter()
        .find(|m| m.details.uid == 2)
        .expect("message 2");
    let changed = events.messages_changed();
    imap.mailbox().set_nil_body("INBOX", 2, true).await;

    let err = syncer.fetch_body(header.id).await.expect_err("no body");
    assert_eq!(err.kind(), SyncErrorKind::NoBody, "{err:?}");
    let stored = store
        .get_message_header(header.id)
        .expect("get")
        .expect("the row stays");
    assert_ne!(stored.body_state, BodyState::Fetched);
    assert_eq!(events.messages_changed(), changed);

    // The server answers with the body again: the next open stores it.
    imap.mailbox().set_nil_body("INBOX", 2, false).await;
    syncer.fetch_body(header.id).await.expect("fetches");
    assert_eq!(
        store.get_body(header.id).expect("body"),
        raws(2).get(1).cloned()
    );
}

#[tokio::test]
async fn unknown_folder_and_message_are_errors_not_panics() {
    let imap = fake(raws(1), &[]).await;
    let (store, account, _) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    );
    assert!(matches!(
        syncer.sync_folder(FolderId(999)).await,
        Err(SyncError::UnknownFolder)
    ));
    assert!(matches!(
        syncer.fetch_body(MessageId(999)).await,
        Err(SyncError::UnknownMessage)
    ));
    // A folder is NotFound; a message is MessageGone, not a folder problem (#748).
    let kinds: Vec<SyncErrorKind> = events
        .all()
        .iter()
        .filter_map(|e| match e {
            CoreEvent::SyncError { kind, .. } => Some(*kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        vec![SyncErrorKind::NotFound, SyncErrorKind::MessageGone]
    );
}

#[tokio::test]
async fn a_folder_too_big_for_one_search_line_syncs_newest_first() {
    // Issue #282: Gmail's `* SEARCH` answer for a big inbox was one line
    // longer than the 64 KiB limit (LineTooLong on UID SEARCH). 200 000
    // UIDs in one answer would be about 1.3 MB.
    const COUNT: u32 = 200_000;
    let imap = fake(raws(usize::try_from(COUNT).expect("fits")), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    );

    // First sync: the newest 200, one window.
    assert_eq!(syncer.sync_folder(folder).await.expect("first sync"), 200);
    let mut uids = store.list_uids(folder).expect("uids");
    uids.sort_unstable();
    assert_eq!(uids, range(COUNT - 199, COUNT));

    // Refresh: changes and new mail, still within the line limit.
    syncer.sync_changes(folder).await.expect("refresh");
    // Older mail: the next 200 below the oldest stored.
    assert_eq!(
        syncer.load_older(folder, 200).await.expect("load older"),
        200
    );
    let mut uids = store.list_uids(folder).expect("uids");
    uids.sort_unstable();
    assert_eq!(uids, range(COUNT - 399, COUNT));
    assert!(
        !events
            .all()
            .iter()
            .any(|e| matches!(e, CoreEvent::SyncError { .. })),
        "{:?}",
        events.all()
    );
    // Each search asked for at most one window.
    let searches = imap
        .received_commands()
        .await
        .iter()
        .filter(|c| *c == "UID SEARCH")
        .count();
    assert!(searches <= 4, "{searches} searches");
}

#[tokio::test]
async fn gmails_starred_and_important_are_virtual_folders_with_no_role() {
    // #390: listed with \Flagged and \Important, "[Gmail]/Starred" and
    // "[Gmail]/Important" are virtual folders, shown like the rest of
    // "[Gmail]" instead of by their raw paths.
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", raws(1))
        .gmail_layout()
        .start()
        .await
        .expect("fake imap starts");
    let (store, account, _) = setup();
    let mut session = connect(&imap).await;
    let listed = session.list_folders().await.expect("list");
    mailcrane_imap::save_folders(&store, account, &listed).expect("save");

    let folders = store.list_folders(account).expect("folders");
    let details = |name: &str| {
        folders
            .iter()
            .find(|f| f.details.remote_name == name)
            .unwrap_or_else(|| panic!("{name} listed"))
            .details
            .clone()
    };
    let role = |name: &str| details(name).role;
    // Virtual folders: a virtual role and no role, so nothing moves into them.
    assert_eq!(
        details("[Gmail]/Starred").virtual_role,
        Some(VirtualRole::Starred)
    );
    assert_eq!(
        details("[Gmail]/Important").virtual_role,
        Some(VirtualRole::Important)
    );
    assert_eq!(role("[Gmail]/Starred"), None);
    assert_eq!(role("[Gmail]/Important"), None);
    assert!(folders
        .iter()
        .filter(|f| f.details.role.is_some())
        .all(|f| f.details.virtual_role.is_none()));
    // The others are unchanged.
    assert_eq!(role("INBOX"), Some(FolderRole::Inbox));
    assert_eq!(role("[Gmail]/All Mail"), Some(FolderRole::All));
    assert_eq!(role("[Gmail]/Sent Mail"), Some(FolderRole::Sent));
    assert_eq!(role("[Gmail]/Drafts"), Some(FolderRole::Drafts));
    assert_eq!(role("[Gmail]/Spam"), Some(FolderRole::Spam));
    assert_eq!(role("[Gmail]/Trash"), Some(FolderRole::Trash));
    assert_eq!(role("[Gmail]"), None);
}

#[tokio::test]
async fn important_counts_only_on_gmail_but_flagged_counts_anywhere() {
    // #390 review: \Important isn't in RFC 6154, so on a server without the
    // Gmail quirk (no X-GM-EXT-1) a folder carrying it stays an ordinary
    // folder. \Flagged is RFC 6154 and means starred everywhere.
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", raws(1))
        .folder("Important", Vec::new())
        .special_use("Important", "\\Important")
        .folder("Flagged", Vec::new())
        .special_use("Flagged", "\\Flagged")
        .start()
        .await
        .expect("fake imap starts");
    let (store, account, _) = setup();
    let mut session = connect(&imap).await;
    assert!(!session
        .quirks()
        .contains(&mailcrane_imap::ServerQuirk::GmailLabels));
    let listed = session.list_folders().await.expect("list");
    mailcrane_imap::save_folders(&store, account, &listed).expect("save");
    let folders = store.list_folders(account).expect("folders");
    let virtual_role = |name: &str| {
        folders
            .iter()
            .find(|f| f.details.remote_name == name)
            .unwrap_or_else(|| panic!("{name} listed"))
            .details
            .virtual_role
    };
    assert_eq!(virtual_role("Important"), None);
    assert_eq!(virtual_role("Flagged"), Some(VirtualRole::Starred));
}

#[tokio::test]
async fn gmail_layout_syncs_every_folder_and_never_selects_the_noselect_parent() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", raws(3))
        .gmail_layout()
        .start()
        .await
        .expect("fake imap starts");
    let (store, account, _) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let listed = session.list_folders().await.expect("list");
    mailcrane_imap::save_folders(&store, account, &listed).expect("save");

    let folders = store.list_folders(account).expect("folders");
    let parent = folders
        .iter()
        .find(|f| f.details.remote_name == "[Gmail]")
        .expect("[Gmail] stays in the folder tree");
    assert!(!parent.details.selectable);
    let sent = folders
        .iter()
        .find(|f| f.details.remote_name == "[Gmail]/Sent Mail")
        .expect("child with a space in its name");
    assert!(sent.details.selectable);

    let mut syncer = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    );
    for folder in &folders {
        let name = &folder.details.remote_name;
        syncer
            .sync_folder(folder.id)
            .await
            .unwrap_or_else(|e| panic!("sync {name}: {e:?}"));
        syncer
            .sync_changes(folder.id)
            .await
            .unwrap_or_else(|e| panic!("refresh {name}: {e:?}"));
        syncer
            .load_older(folder.id, 10)
            .await
            .unwrap_or_else(|e| panic!("load older {name}: {e:?}"));
    }
    assert_eq!(
        syncer.sync_changes(parent.id).await.expect("skip").strategy,
        super::super::Strategy::NotSelectable
    );
    assert!(events
        .all()
        .iter()
        .all(|e| !matches!(e, CoreEvent::SyncError { .. })));

    let selected = imap.selected_folders().await;
    assert!(!selected.iter().any(|n| n == "[Gmail]"), "{selected:?}");
    assert!(
        selected.iter().any(|n| n == "[Gmail]/Sent Mail"),
        "{selected:?}"
    );
    let inbox = folders
        .iter()
        .find(|f| f.details.remote_name == "INBOX")
        .expect("inbox");
    assert_eq!(store.list_uids(inbox.id).expect("uids").len(), 3);
}

#[tokio::test]
async fn a_stored_folder_whose_name_holds_a_nul_is_passed_over_not_failed() {
    // #2480: a folder stored under a name holding a NUL before #2476 can
    // never be selected (CHAR8 excludes NUL, so not even a literal carries
    // it): every pass used to fail on it before sending anything. Once the
    // list is saved it is not selectable, and syncing it does nothing, as
    // for a `\Noselect` folder.
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", raws(3))
        .folder("Arc\0hive", raws(2))
        .start()
        .await
        .expect("fake imap starts");
    let (store, account, inbox) = setup();
    let nul = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "Arc\0hive".into(),
            display_name: "Arc\0hive".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: Some(UV),
            uidnext: Some(3),
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    stored_header(&store, nul, 1);
    stored_header(&store, nul, 2);
    let events = Events::default();
    let mut session = connect(&imap).await;
    let listed = session.list_folders().await.expect("list");
    assert!(listed.skipped.contains("Arc\0hive"), "{listed:?}");
    crate::account::stored::save_listed_folders(&store, account, &listed, &events).expect("save");
    let row = store.get_folder(nul).expect("get").expect("kept");
    assert!(!row.details.selectable);
    // The app is told the folder changed (#2480 review).
    assert!(events
        .all()
        .iter()
        .any(|e| matches!(e, CoreEvent::FolderChanged { folder_id } if *folder_id == nul)));

    let mut syncer = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    );
    for folder in [inbox, nul] {
        syncer
            .sync_folder(folder)
            .await
            .unwrap_or_else(|e| panic!("sync {folder:?}: {e:?}"));
    }
    assert_eq!(
        syncer.sync_changes(nul).await.expect("skip").strategy,
        super::super::Strategy::NotSelectable
    );
    assert_eq!(syncer.load_older(nul, 10).await.expect("skip"), 0);
    assert!(events
        .all()
        .iter()
        .all(|e| !matches!(e, CoreEvent::SyncError { .. })));
    // Its messages are kept, and only the Inbox was opened.
    assert_eq!(store.list_uids(nul).expect("uids").len(), 2);
    assert_eq!(store.list_uids(inbox).expect("uids").len(), 3);
    let opened = imap.selected_folders().await;
    assert!(
        !opened.is_empty() && opened.iter().all(|n| n == "INBOX"),
        "{opened:?}"
    );
}

#[tokio::test]
async fn a_refused_select_logs_the_command_and_error_but_no_server_text() {
    // The fake lists the folder as `\Noselect` and answers its SELECT with
    // "NO [NONEXISTENT] no such folder". Still listed, so it is kept and the
    // sync's own error is logged (a folder gone from the LIST would be
    // removed and logged as `UnknownFolder`, #1447).
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", raws(1))
        .noselect("Private Stuff")
        .start()
        .await
        .expect("fake imap starts");
    let (store, account, _) = setup();
    let missing = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "Private Stuff".into(),
            display_name: "Private Stuff".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    let events = Events::default();
    let mut session = connect(&imap).await;
    let error = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    )
    .sync_folder(missing)
    .await
    .expect_err("SELECT is refused");

    // A folder list was read after the refusal (#1447); report() logged the
    // command that failed, taken before it.
    assert_eq!(session.last_command(), Some("LIST"));
    // What report() really logged for this failure (#1447 review).
    let logged: Vec<FailureLog> = super::LOGGED.with(|l| l.borrow().clone());
    let log = *logged
        .iter()
        .find(|l| l.stage == "sync")
        .expect("the sync failure is logged");
    assert_eq!(logged.iter().filter(|l| l.stage == "sync").count(), 1);
    assert_eq!(log.kind, error.kind());
    assert_eq!(
        log,
        FailureLog {
            stage: "sync",
            kind: SyncErrorKind::Protocol,
            error: "CommandFailed",
            command: "SELECT",
            store: "none",
            field: "none",
            sqlite: "none",
            sqlite_code: 0,
        }
    );
    // No server text, folder name, account or credential in it. (Every
    // field is a `&'static str` or an enum, so none could get in.)
    let text = format!("{log:?}");
    for secret in ["no such folder", "NONEXISTENT", "Private", USER, PASSWORD] {
        assert!(!text.contains(secret), "{text} holds {secret:?}");
    }
}

#[test]
fn a_database_failure_logs_the_sqlite_code_but_no_values() {
    let conn = rusqlite::Connection::open_in_memory().expect("open");
    conn.execute_batch(
        "CREATE TABLE m (folder_id INTEGER, uid INTEGER, subject TEXT, UNIQUE (folder_id, uid));
         INSERT INTO m VALUES (1, 42, 'Private subject');",
    )
    .expect("schema");
    let error = conn
        .execute_batch("INSERT INTO m VALUES (1, 42, 'Private subject');")
        .expect_err("duplicate");
    let error = SyncError::Store(mailcrane_store::StoreError::from(error));

    let log = FailureLog::new("sync", &error, Some("UID FETCH"));
    assert_eq!(
        log,
        FailureLog {
            stage: "sync",
            kind: SyncErrorKind::Storage,
            error: "Store",
            command: "UID FETCH",
            store: "Sqlite",
            field: "none",
            sqlite: "SQLITE_CONSTRAINT_UNIQUE",
            sqlite_code: rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE,
        }
    );
    let text = format!("{log:?}");
    for secret in ["Private", "42", "folder_id", "m.uid"] {
        assert!(!text.contains(secret), "{text} holds {secret:?}");
    }

    // The same through the IMAP error (save_folders).
    let wrapped = SyncError::Imap(mailcrane_imap::ImapError::Store(
        mailcrane_store::StoreError::Invalid { field: "uid" },
    ));
    let log = FailureLog::new("list folders", &wrapped, Some("LIST"));
    assert_eq!(
        (log.store, log.field, log.sqlite),
        ("Invalid", "uid", "none")
    );
}

/// A message header in `folder`, seen and flagged.
fn stored_header(store: &Store, folder: FolderId, uid: u32) -> MessageId {
    stored_header_clipped(store, folder, uid, false)
}

/// [`stored_header`], with header sync's guess at the paperclip (`has_attachments`).
fn stored_header_clipped(
    store: &Store,
    folder: FolderId,
    uid: u32,
    has_attachments: bool,
) -> MessageId {
    store
        .upsert_message_header(&mailcrane_store::NewMessageHeader {
            folder_id: folder,
            uid,
            message_id_header: Some(format!("<{uid}@example.net>")),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Lunch".into(),
            from_name: None,
            from_addr: Some("ana@example.net".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: 1_790_000_000,
            internal_date: 1_790_000_000,
            size: 40,
            flags: mailcrane_store::Flags {
                seen: true,
                flagged: true,
                ..Default::default()
            },
            keywords_json: "[]".into(),
            has_attachments,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("header")
}

const RAW: &[u8] = b"From: ana@example.net\r\nSubject: Lunch\r\n\r\nSee you at noon\r\n";

/// The `UIDVALIDITY` [`setup_synced`] stores.
const UV: i64 = 7;

/// [`setup`], with the folder's `UIDVALIDITY` stored as a sync does.
fn setup_synced() -> (Store, AccountId, FolderId) {
    let (store, account, folder) = setup();
    store
        .reset_folder_reporting(folder, UV, 1)
        .expect("uidvalidity");
    (store, account, folder)
}

/// UID `uid` of `folder` under [`UV`].
fn imap(folder: FolderId, uid: u32) -> RowIdentity<'static> {
    RowIdentity::Imap {
        folder,
        uidvalidity: UV,
        uid,
    }
}

#[test]
fn an_opened_body_is_saved_under_the_urgent_mark_and_only_then() {
    // #473: the mark covers the save itself, on the thread that writes, and
    // nothing else; background saves (prefetch, sync) aren't marked.
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("urgent.db");
    let store = Store::open(&path).expect("store");
    let folder = {
        let account = store
            .insert_account(&NewAccount {
                display_name: "Alice".into(),
                email: USER.into(),
                imap_host: "localhost".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "localhost".into(),
                smtp_port: 587,
                smtp_security: Security::Starttls,
                username: USER.into(),
            })
            .expect("account");
        store
            .upsert_folder(&NewFolder {
                account_id: account,
                remote_name: "INBOX".into(),
                display_name: "INBOX".into(),
                delimiter: Some("/".into()),
                role: None,
                uidvalidity: Some(UV),
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder")
    };
    let opened = stored_header(&store, folder, 1);
    let background = stored_header(&store, folder, 2);
    super::OPENED_SAVES.with(|s| s.borrow_mut().clear());
    assert!(!store.urgent_here(), "not marked before");
    super::save_opened_body(&store, opened, imap(folder, 1), RAW).expect("saved");
    assert!(!store.urgent_here(), "nor after");
    super::save_body(&store, background, Some(imap(folder, 2)), RAW).expect("saved");
    assert_eq!(
        super::OPENED_SAVES.with(|s| s.borrow().clone()),
        [true],
        "one opened save, under the mark; the background save isn't counted"
    );
    assert!(store.get_body(background).expect("body").is_some());
}

#[tokio::test]
async fn opening_a_message_on_imap_saves_through_the_opened_path() {
    let imap = fake(raws(1), &[]).await;
    let (store, account, folder) = setup();
    let events = Events::default();
    let mut session = connect(&imap).await;
    let mut syncer = FolderSyncer::new(
        &store,
        &mut session,
        &events,
        account,
        SyncConfig::default(),
    );
    syncer.sync_folder(folder).await.expect("syncs");
    let id = store
        .list_messages(folder, 10, 0)
        .expect("page")
        .first()
        .expect("message")
        .id;
    super::OPENED_SAVES.with(|s| s.borrow_mut().clear());
    syncer.fetch_body(id).await.expect("fetches");
    // In memory there's no shared file, so no mark; what counts is the path.
    assert_eq!(super::OPENED_SAVES.with(|s| s.borrow().len()), 1);
}

#[test]
fn an_opened_save_writes_only_the_body_and_its_parts() {
    // #472 condition 1: it can run beside a sync because it never touches
    // the flags, folder or other columns the sync owns.
    let (store, _, folder) = setup_synced();
    let id = stored_header(&store, folder, 1);
    let before = store.get_message_header(id).expect("get").expect("header");
    super::save_opened_body(&store, id, imap(folder, 1), RAW).expect("saved");
    let after = store.get_message_header(id).expect("get").expect("header");
    assert_eq!(after.body_state, BodyState::Fetched);
    assert_eq!(after.details.folder_id, before.details.folder_id);
    assert_eq!(after.details.uid, before.details.uid);
    assert_eq!(after.details.flags, before.details.flags);
    assert_eq!(after.details.subject, before.details.subject);
    assert_eq!(after.details.keywords_json, before.details.keywords_json);
}

#[test]
fn a_message_removed_before_its_body_is_saved_is_dropped_quietly() {
    // #472 condition 2: no error for the opener, and no row comes back.
    let (store, _, folder) = setup_synced();
    let id = stored_header(&store, folder, 1);
    store.delete_message_row(id).expect("removed by the sync");
    assert!(matches!(
        super::save_opened_body(&store, id, imap(folder, 1), RAW),
        Ok(())
    ));
    assert!(store.get_message_header(id).expect("get").is_none());
    assert!(store.get_body(id).expect("body").is_none());
}

#[test]
fn a_sync_writing_the_header_again_keeps_a_stored_body() {
    // #472 condition 3: the sync's header upsert never clears the body.
    let (store, _, folder) = setup_synced();
    let id = stored_header(&store, folder, 1);
    super::save_opened_body(&store, id, imap(folder, 1), RAW).expect("saved");
    let again = stored_header(&store, folder, 1);
    assert_eq!(again, id, "same row");
    assert_eq!(
        store
            .get_message_header(id)
            .expect("get")
            .expect("header")
            .body_state,
        BodyState::Fetched
    );
    assert_eq!(store.get_body(id).expect("body").as_deref(), Some(RAW));
}

#[test]
fn a_jmap_open_never_saves_into_a_row_that_took_its_id() {
    // #488 review: row ids were reused before migration 0027. The sync
    // deletes the newest row and inserts another email, which gets the same
    // id; the open still holding the old id must not write its body there.
    let (dir, store, account, folder) = setup_reusing_unsynced();
    let old = stored_header(&store, folder, 1);
    store.delete_message_row(old).expect("the sync removes it");
    forget_deleted_ids(&dir);
    let new = stored_header(&store, folder, 2);
    assert_eq!(new, old, "the id was reused");
    let email = RowIdentity::Jmap {
        account,
        email_id: "M-old",
    };
    assert!(matches!(
        super::save_opened_body(&store, old, email, RAW),
        Ok(())
    ));
    let row = store.get_message_header(new).expect("get").expect("header");
    assert_eq!(row.body_state, BodyState::None, "the new email has no body");
    assert!(store.get_body(new).expect("body").is_none());
}

#[test]
fn an_imap_save_never_lands_in_a_row_that_took_its_id() {
    // #503: the sync deletes UID 1 and stores UID 2, which gets the same row
    // id. An open or a background download still holding the old id must
    // not write UID 1's body there.
    let (dir, store, _, folder) = setup_reusing();
    let old = stored_header(&store, folder, 1);
    store.delete_message_row(old).expect("the sync removes it");
    forget_deleted_ids(&dir);
    let new = stored_header(&store, folder, 2);
    assert_eq!(new, old, "the id was reused");
    assert!(matches!(
        super::save_opened_body(&store, old, imap(folder, 1), RAW),
        Ok(())
    ));
    assert!(matches!(
        super::save_body(&store, old, Some(imap(folder, 1)), RAW),
        Err(SyncError::UnknownMessage)
    ));
    let row = store.get_message_header(new).expect("get").expect("header");
    assert_eq!(row.body_state, BodyState::None, "UID 2 has no body");
    assert!(store.get_body(new).expect("body").is_none());
}

#[test]
fn an_imap_save_never_lands_in_a_renumbered_folder() {
    // #503: same folder and UID, but the server renumbered the folder
    // (RFC 9051 §2.3.1.1), so UID 1 is another message now.
    let (dir, store, _, folder) = setup_reusing();
    let old = stored_header(&store, folder, 1);
    store
        .reset_folder_reporting(folder, UV + 1, 1)
        .expect("renumbered");
    forget_deleted_ids(&dir);
    let new = stored_header(&store, folder, 1);
    assert_eq!(new, old, "the id was reused");
    assert!(matches!(
        super::save_body(&store, old, Some(imap(folder, 1)), RAW),
        Err(SyncError::UnknownMessage)
    ));
    assert!(store.get_body(new).expect("body").is_none());
}

#[tokio::test]
async fn only_an_explicit_login_rejection_asks_to_sign_in_again() {
    // #766 (RFC 5530 §3): what a refused IMAP login means, by its response code. Only
    // AUTHENTICATIONFAILED and EXPIRED ask for new credentials; UNAVAILABLE is temporary; the
    // provider's refusals and LOGINDISABLED have their own kinds; a bare NO proves nothing alone.
    let cases = [
        (Some("AUTHENTICATIONFAILED"), SyncErrorKind::SignInAgain),
        (Some("EXPIRED"), SyncErrorKind::SignInAgain),
        (Some("UNAVAILABLE"), SyncErrorKind::Network),
        (Some("AUTHORIZATIONFAILED"), SyncErrorKind::AccountRefused),
        (Some("CONTACTADMIN"), SyncErrorKind::AccountRefused),
        (None, SyncErrorKind::Auth),
    ];
    for (code, want) in cases {
        let fault = match code {
            Some(c) => Fault::RejectLoginWith(c.to_owned()),
            None => Fault::RejectLogin,
        };
        let imap = FakeImap::builder()
            .user(USER, PASSWORD)
            .fault(fault)
            .start()
            .await
            .expect("fake imap starts");
        let mut config =
            ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
                .with_extra_root_cert(imap.root_cert_der().to_vec());
        config.command_timeout = Duration::from_millis(500);
        let Err(err) = Session::connect(&config, USER, &Secret::new(PASSWORD)).await else {
            panic!("{code:?}: the login was accepted");
        };
        assert_eq!(SyncError::from(err).kind(), want, "{code:?}");
    }
    assert_eq!(
        SyncError::from(mailcrane_imap::ImapError::LoginDisabled).kind(),
        SyncErrorKind::LoginDisabled
    );
}

#[test]
fn jmap_401_asks_to_sign_in_again_and_403_is_the_providers() {
    // #766: HTTP 401 rejected the credentials; 403 knows the account but won't let it in; the
    // network and 5xx stay temporary.
    use mailcrane_jmap::JmapError as J;
    assert_eq!(
        SyncError::from(J::Unauthorized).kind(),
        SyncErrorKind::SignInAgain
    );
    assert_eq!(
        SyncError::from(J::TokenRequired).kind(),
        SyncErrorKind::SignInAgain
    );
    assert_eq!(
        SyncError::from(J::Forbidden).kind(),
        SyncErrorKind::AccountRefused
    );
    assert_eq!(SyncError::from(J::Network).kind(), SyncErrorKind::Network);
}

/// The encrypted fixtures and the token in each one's plaintext (`tests/fixtures/pgp/README.md`).
const PGP_CANARIES: &[(&str, &str)] = &[
    ("encrypted.eml", "canary-6f1c2a9e0d4b7e35"),
    ("encrypted-html-cid.eml", "canary-a83d5f10c2e97b64"),
    ("signed-then-encrypted.eml", "canary-90e3c6a1b5d27f48"),
    ("signed-encrypted-combined.eml", "canary-d4096be1735fa2c8"),
    ("inline-encrypted.eml", "canary-1c8f07e4a29b6d53"),
    ("partial-signed-in-encrypted.eml", "canary-3e7b90d14a6f2c58"),
    (
        "combined-around-unknown-signed.eml",
        "canary-b5c2e8019d7a4f63",
    ),
];

fn pgp_fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// A platform key that "wraps" by copying: enough to store and unwrap alice's key here.
struct PassThrough(Mutex<bool>);

impl crate::secret_at_rest::KeyWrap for PassThrough {
    fn key_state(
        &self,
        _: crate::secret_at_rest::WrapPolicy,
    ) -> Result<crate::secret_at_rest::KeyState, crate::secret_at_rest::WrapError> {
        Ok(if *self.0.lock().expect("lock") {
            crate::secret_at_rest::KeyState::Present
        } else {
            crate::secret_at_rest::KeyState::Missing
        })
    }
    fn create_key(
        &self,
        _: crate::secret_at_rest::WrapPolicy,
    ) -> Result<(), crate::secret_at_rest::WrapError> {
        *self.0.lock().expect("lock") = true;
        Ok(())
    }
    fn delete_key(
        &self,
        _: crate::secret_at_rest::WrapPolicy,
    ) -> Result<(), crate::secret_at_rest::WrapError> {
        *self.0.lock().expect("lock") = false;
        Ok(())
    }
    fn wrap(
        &self,
        _: crate::secret_at_rest::WrapPolicy,
        _: &[u8],
        plaintext: &[u8],
    ) -> Result<crate::secret_at_rest::Wrapped, crate::secret_at_rest::WrapError> {
        Ok(crate::secret_at_rest::Wrapped {
            nonce: vec![0; 12],
            ciphertext: plaintext.to_vec(),
        })
    }
    fn unwrap(
        &self,
        _: crate::secret_at_rest::WrapPolicy,
        _: &[u8],
        _: &[u8],
        ciphertext: &[u8],
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, crate::secret_at_rest::WrapError> {
        Ok(zeroize::Zeroizing::new(ciphertext.to_vec()))
    }
}

fn holds(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// The message's indexed search text.
fn search_text(dir: &tempfile::TempDir, id: MessageId) -> String {
    let conn = rusqlite::Connection::open(dir.path().join("m.db")).expect("open");
    conn.query_row(
        "SELECT body_text FROM messages_fts WHERE rowid = ?1",
        [id.0],
        |row| row.get(0),
    )
    .expect("indexed")
}

/// #526's canary on disk: an encrypted message is saved and opened the app's way (keys from
/// the store), and its plaintext is in neither the database nor its WAL, before or after a
/// checkpoint. No snippet and no search text from its armor or ciphertext either.
#[test]
fn decrypted_text_never_reaches_the_database() {
    let (dir, store, _account, folder) = setup_reusing_unsynced();
    let kw = PassThrough(Mutex::new(false));
    crate::pgp::import(
        &store,
        &kw,
        &pgp_fixture("alice.sec.asc"),
        None,
        None,
        crate::secret_at_rest::WrapPolicy::Plain,
        1_800_000_000,
    )
    .expect("alice's key");
    for (uid, (name, canary)) in (1..).zip(PGP_CANARIES) {
        let raw = pgp_fixture(name);
        let id = stored_header(&store, folder, uid);
        super::save_body(&store, id, None, &raw).expect("saved");
        let opened = crate::pgp::open_stored(&store, &kw, &raw, USER)
            .expect("opens")
            .expect("protected");
        let content = opened.content.expect(name);
        assert!(
            holds(&content.bytes, canary.as_bytes()),
            "{name}: the canary is in what's shown"
        );
        let header = store.get_message_header(id).expect("read").expect("row");
        assert_eq!(header.details.snippet, "", "{name}: no snippet");
        assert_eq!(search_text(&dir, id), "", "{name}: no search text");
    }
    // Encrypted to someone else: saved, never opened.
    let other = stored_header(&store, folder, 100);
    super::save_body(&store, other, None, &pgp_fixture("encrypted-other-key.eml")).expect("saved");

    let canaries = PGP_CANARIES
        .iter()
        .map(|(_, canary)| *canary)
        .chain(["canary-2b7e41d09f6c3a85"]);
    let scan = |when: &str| {
        for file in ["m.db", "m.db-wal"] {
            let path = dir.path().join(file);
            // The WAL is gone once checkpointed; the database never is.
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(e) if file == "m.db-wal" && e.kind() == std::io::ErrorKind::NotFound => {
                    Vec::new()
                }
                Err(e) => panic!("{file}: {e}"),
            };
            for canary in canaries.clone() {
                assert!(
                    !holds(&bytes, canary.as_bytes()),
                    "{canary} in {file} {when}"
                );
            }
        }
    };
    scan("before the checkpoint");
    let conn = rusqlite::Connection::open(dir.path().join("m.db")).expect("open");
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .expect("checkpoint");
    drop(conn);
    scan("after the checkpoint");
}

/// An encrypted block that can't be opened (text around it, or beside an HTML part) still
/// gives no snippet and no search text; a signed-only message keeps both.
#[test]
fn any_encrypted_block_gives_no_snippet_or_search_text() {
    let alternative = b"From: alice@example.org\r\nTo: bob@example.org\r\nSubject: s\r\n\
MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"b\"\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n\r\nhQEMA1b2c3d4e5f6\r\n\
-----END PGP MESSAGE-----\r\n--b\r\nContent-Type: text/html\r\n\r\n<p>hQEMA1b2c3d4e5f6</p>\r\n--b--\r\n"
        .to_vec();
    for (name, raw) in [
        (
            "inline-encrypted-partial.eml",
            pgp_fixture("inline-encrypted-partial.eml"),
        ),
        ("alternative", alternative),
    ] {
        let parsed = super::parse_body(MessageId(1), &raw);
        assert_eq!(parsed.snippet, "", "{name}: no snippet");
        assert_eq!(parsed.body_text, "", "{name}: no search text");
    }
    let signed = super::parse_body(MessageId(1), &pgp_fixture("inline-signed.eml"));
    assert!(
        !signed.snippet.is_empty(),
        "a signed message keeps its snippet"
    );
    assert!(!signed.body_text.is_empty(), "and its search text");
}

fn smime_fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/smime/messages/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// S/MIME enveloped-data and authEnveloped-data (#667) are encrypted like OpenPGP: no snippet and
/// no search text. Signed S/MIME keeps both, as signed OpenPGP does. Drafts and replies, which
/// decrypt only OpenPGP, keep their OpenPGP-only test, so an S/MIME draft is never `Locked`.
#[test]
fn smime_encrypted_mail_gives_no_snippet_or_search_text_and_signed_mail_keeps_it() {
    for name in [
        "enveloped-cbc.eml",
        "auth-enveloped-gcm.eml",
        "enveloped-for-dave.eml",
        "compressed.eml",
    ] {
        let raw = smime_fixture(name);
        assert!(super::is_encrypted(&raw), "{name}: encrypted");
        assert!(!super::is_pgp_encrypted(&raw), "{name}: not OpenPGP");
        let parsed = super::parse_body(MessageId(1), &raw);
        assert_eq!(parsed.snippet, "", "{name}: no snippet");
        assert_eq!(parsed.body_text, "", "{name}: no search text");
    }
    for name in ["signed-trusted.eml", "signed-opaque-stream.eml"] {
        let raw = smime_fixture(name);
        assert!(!super::is_encrypted(&raw), "{name}: only signed");
    }
    let pgp = pgp_fixture("encrypted.eml");
    assert!(super::is_encrypted(&pgp) && super::is_pgp_encrypted(&pgp));
    let signed = super::parse_body(MessageId(1), &smime_fixture("signed-trusted.eml"));
    assert!(
        signed.body_text.contains("Hello from the example.org"),
        "a detached-signed message keeps its search text"
    );
}

/// Autocrypt Level 1 (#528): a downloaded body updates the sender's peer state, after the save
/// and with the time of receipt (the row's internal date) as the cap on a forged future Date.
#[test]
fn a_saved_body_updates_autocrypt_peer_state_with_its_time_of_receipt() {
    let (store, account, folder) = setup_synced();
    let id = stored_header(&store, folder, 1);
    let received = store
        .get_message_header(id)
        .expect("get")
        .expect("header")
        .details
        .internal_date;
    let key = mailcrane_pgp::generate("Ana <ana@example.net>")
        .expect("key")
        .public_key_bytes()
        .expect("public");
    let field = mailcrane_pgp::format_autocrypt(
        mailcrane_pgp::HeaderKind::Autocrypt,
        "ana@example.net",
        mailcrane_pgp::PreferEncrypt::Mutual,
        &key,
    )
    .expect("header");
    let raw = format!(
        "From: ana@example.net\r\nTo: {USER}\r\nDate: Fri, 1 Jan 2100 00:00:00 +0000\r\n\
         Subject: Lunch\r\n{field}\r\n\r\nSee you at noon\r\n"
    );
    super::save_body(&store, id, Some(imap(folder, 1)), raw.as_bytes()).expect("saved");
    let peer = store
        .autocrypt_peer(account, "ana@example.net")
        .expect("read")
        .expect("peer");
    assert_eq!(peer.public_key.as_deref(), Some(key.as_slice()));
    assert!(peer.prefer_encrypt);
    assert_eq!(
        peer.autocrypt_timestamp,
        Some(received),
        "capped at receipt"
    );
    assert_eq!(peer.last_seen, Some(received));
}

/// Sets row `id`'s snippet and search text as a sync before #1244 left
/// them, and queues it as migration 0051 does (#1246).
fn stored_before_1244(dir: &tempfile::TempDir, id: MessageId, snippet: &str, body_text: &str) {
    let conn = rusqlite::Connection::open(dir.path().join("m.db")).expect("open");
    conn.execute(
        "UPDATE messages SET snippet = ?2 WHERE id = ?1",
        rusqlite::params![id.0, snippet],
    )
    .expect("snippet");
    conn.execute(
        "UPDATE messages_fts SET body_text = ?2 WHERE rowid = ?1",
        rusqlite::params![id.0, body_text],
    )
    .expect("search text");
    conn.execute(
        "INSERT INTO snippet_repairs (message_id) VALUES (?1)",
        rusqlite::params![id.0],
    )
    .expect("queue");
}

fn repairs_queued(dir: &tempfile::TempDir) -> i64 {
    let conn = rusqlite::Connection::open(dir.path().join("m.db")).expect("open");
    conn.query_row("SELECT count(*) FROM snippet_repairs", [], |r| r.get(0))
        .expect("count")
}

/// How many messages a search for `word` finds.
fn found(store: &Store, word: &str) -> usize {
    store
        .search_messages(&mailcrane_store::SearchFilter {
            account: None,
            account_name: None,
            folder: None,
            folder_name: None,
            folder_role: None,
            fts: Some(format!("\"{word}\"")),
            unread: false,
            flagged: false,
            has_attachment: false,
            labels: Vec::new(),
            after: None,
            before: None,
            limit: 10,
        })
        .expect("search")
        .len()
}

fn snippet_of(store: &Store, id: MessageId) -> String {
    store
        .get_message_header(id)
        .expect("get")
        .expect("header")
        .details
        .snippet
}

/// A plain part holding an HTML document is indexed by its visible text (#1246).
#[test]
fn a_plain_part_holding_html_is_indexed_by_its_visible_text() {
    let raw = b"From: ana@example.net\r\nSubject: s\r\nContent-Type: text/plain\r\n\r\n\
<!DOCTYPE html><html><body><p>Parcel delivered</p></body></html>\r\n";
    let parsed = super::parse_body(MessageId(1), raw);
    assert_eq!(parsed.body_text, "Parcel delivered");
    assert_eq!(parsed.snippet, "Parcel delivered");
}

/// #1246: a queued row with a stored body gets what a sync stores today.
#[test]
fn a_repair_rederives_a_stored_bodys_snippet_and_search_text() {
    let (dir, store, _account, folder) = setup_reusing_unsynced();
    let id = stored_header(&store, folder, 1);
    let raw = b"From: ana@example.net\r\nSubject: s\r\nContent-Type: text/plain\r\n\r\n\
<HTML> <BODY> Hello Ann, the doctype is fine</BODY></HTML>\r\n";
    assert!(store
        .store_parsed_body(id, raw, 1, "", Some(BodyFiles::all_listed(&[])))
        .expect("body"));
    stored_before_1244(
        &dir,
        id,
        "<HTML> <BODY> Hello Ann",
        "<HTML> <BODY> Hello Ann, the doctype is fine</BODY></HTML>",
    );
    assert_eq!(found(&store, "body"), 1, "the tags are indexed before");

    assert_eq!(super::repair_snippets(&store, 500).expect("repair"), 1);
    assert_eq!(snippet_of(&store, id), "Hello Ann, the doctype is fine");
    assert_eq!(found(&store, "body"), 0, "the tags aren't");
    assert_eq!(found(&store, "doctype"), 1, "the visible text is");
    assert_eq!(found(&store, "Ann"), 1);
    assert_eq!(repairs_queued(&dir), 0);
    assert_eq!(super::repair_snippets(&store, 500).expect("repair"), 0);
}

/// #1246: without a body (a JMAP preview stored raw), the old snippet's
/// visible text, kept when it has none or isn't HTML; the search text stays.
#[test]
fn a_repair_without_a_body_uses_the_old_snippets_visible_text() {
    let (dir, store, _account, folder) = setup_reusing_unsynced();
    let preview = stored_header(&store, folder, 1);
    stored_before_1244(&dir, preview, "<html><body><p>Hi Bob", "Hi Bob");
    let style = stored_header(&store, folder, 2);
    stored_before_1244(&dir, style, "<html><style>p{color:red", "");
    let address = stored_header(&store, folder, 3);
    stored_before_1244(&dir, address, "<bodyshop@example.org> wrote:", "");

    assert_eq!(super::repair_snippets(&store, 2).expect("repair"), 2);
    assert_eq!(repairs_queued(&dir), 1, "the limit holds");
    assert_eq!(super::repair_snippets(&store, 500).expect("repair"), 1);

    assert_eq!(snippet_of(&store, preview), "Hi Bob");
    assert_eq!(found(&store, "Bob"), 1, "the search text stays");
    assert_eq!(
        snippet_of(&store, style),
        "<html><style>p{color:red",
        "no visible text: the old snippet stays rather than an empty one"
    );
    assert_eq!(snippet_of(&store, address), "<bodyshop@example.org> wrote:");
    assert_eq!(repairs_queued(&dir), 0);
}

/// #1246: a row whose repair fails leaves the queue unchanged, and the rows
/// after it are still repaired, so one bad row can't stall the queue.
#[test]
fn a_row_whose_repair_fails_is_dequeued_and_the_next_is_repaired() {
    let (dir, store, _account, folder) = setup_reusing_unsynced();
    let bad = stored_header(&store, folder, 1);
    let raw = b"From: ana@example.net\r\nSubject: s\r\nContent-Type: text/plain\r\n\r\nHi\r\n";
    assert!(store
        .store_parsed_body(bad, raw, 1, "", Some(BodyFiles::all_listed(&[])))
        .expect("body"));
    stored_before_1244(&dir, bad, "<html>Bad", "");
    // A body that isn't a blob: reading it fails.
    let conn = rusqlite::Connection::open(dir.path().join("m.db")).expect("open");
    conn.execute(
        "UPDATE message_bodies SET raw = 42 WHERE message_id = ?1",
        rusqlite::params![bad.0],
    )
    .expect("break the body");
    drop(conn);
    assert!(store.get_body(bad).is_err(), "the repair of this row fails");
    let good = stored_header(&store, folder, 2);
    stored_before_1244(&dir, good, "<html><body><p>Hi Bob", "Hi Bob");

    assert_eq!(super::repair_snippets(&store, 500).expect("repair"), 2);
    assert_eq!(snippet_of(&store, bad), "<html>Bad", "left as it was");
    assert_eq!(snippet_of(&store, good), "Hi Bob");
    assert_eq!(repairs_queued(&dir), 0);
}

/// #1246: a row deleted after it was queued takes its queue row with it.
#[test]
fn a_repair_skips_a_message_deleted_while_queued() {
    let (dir, store, _account, folder) = setup_reusing_unsynced();
    let id = stored_header(&store, folder, 1);
    stored_before_1244(&dir, id, "<html>Gone", "");
    store.delete_message_row(id).expect("delete");
    assert_eq!(super::repair_snippets(&store, 500).expect("repair"), 0);
    assert_eq!(repairs_queued(&dir), 0);
}

/// #1427: PGP/MIME's own parts (the control part and the ciphertext, a detached signature) are
/// never listed as attachments, however the encryption is wrapped or broken.
#[test]
fn pgp_mime_protocol_parts_are_not_attachments() {
    // Only the control part: the ciphertext is missing.
    let one_child = b"From: ana@example.net
To: bob@example.org
Subject: s
MIME-Version: 1.0
Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"e\"

--e
Content-Type: application/pgp-encrypted
Content-Disposition: attachment; filename=\"control\"

Version: 1
--e--
"
    .to_vec();
    let fixtures = [
        "encrypted.eml",
        "encrypted-in-mixed-sole.eml",
        "encrypted-swapped.eml",
        "encrypted-bad-version.eml",
        "signed.eml",
        "signed-encrypted-combined.eml",
    ]
    .map(|name| (name, pgp_fixture(name)));
    for (name, raw) in fixtures.into_iter().chain([("one child", one_child)]) {
        let files = super::parse_body(MessageId(1), &raw)
            .attachments
            .expect("parsed");
        let names: Vec<_> = files.iter().map(|a| &a.filename).collect();
        assert!(files.is_empty(), "{name}: {names:?}");
    }
    // EFAIL's HTML around the ciphertext is the message's own: only the encryption's parts go.
    let efail = super::parse_body(MessageId(1), &pgp_fixture("encrypted-in-mixed-efail.eml"))
        .attachments
        .expect("parsed");
    assert!(
        efail
            .iter()
            .all(|a| a.filename.as_deref() != Some("encrypted.asc")),
        "{:?}",
        efail.iter().map(|a| &a.filename).collect::<Vec<_>>()
    );
}

/// A signed or encrypted message gets no paperclip in the list (#1427).
#[test]
fn a_signed_or_encrypted_message_has_no_attachments_flag() {
    let (store, _account, folder) = setup_synced();
    for (uid, name) in (1..).zip(["signed.eml", "encrypted.eml"]) {
        let id = stored_header(&store, folder, uid);
        super::save_body(&store, id, None, &pgp_fixture(name)).expect("saved");
        assert!(
            store.list_attachments(id).expect("parts").is_empty(),
            "{name}"
        );
        let header = store.get_message_header(id).expect("read").expect("row");
        assert!(!header.details.has_attachments, "{name}");
    }
}

/// A message that is one `smime.p7m` (#2443) stores no attachment row and loses the paperclip
/// header sync guessed from its `attachment` disposition once its body arrives; a `smime.p7m`
/// someone attached beside the text keeps both.
#[test]
fn an_smime_messages_own_p7m_is_no_attachment() {
    let (store, _account, folder) = setup_synced();
    for (uid, name) in (1..).zip([
        "enveloped-aes128.eml",
        "auth-enveloped-gcm.eml",
        "signed-opaque-stream.eml",
    ]) {
        let id = stored_header_clipped(&store, folder, uid, true);
        super::save_body(&store, id, None, &smime_fixture(name)).expect("saved");
        assert!(
            store.list_attachments(id).expect("parts").is_empty(),
            "{name}"
        );
        let header = store.get_message_header(id).expect("read").expect("row");
        assert!(!header.details.has_attachments, "{name}");
    }
    let attached = b"From: ana@example.net\r\nTo: bob@example.org\r\nSubject: file\r\n\
MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\nThe encrypted file you asked for.\r\n\
--b\r\nContent-Type: application/pkcs7-mime; smime-type=enveloped-data; name=\"smime.p7m\"\r\n\
Content-Disposition: attachment; filename=\"smime.p7m\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nMA0KAQI=\r\n--b--\r\n";
    let id = stored_header_clipped(&store, folder, 9, true);
    super::save_body(&store, id, None, attached).expect("saved");
    let names: Vec<_> = store
        .list_attachments(id)
        .expect("parts")
        .into_iter()
        .filter_map(|a| a.details.filename)
        .collect();
    assert_eq!(names, ["smime.p7m"]);
    let header = store.get_message_header(id).expect("read").expect("row");
    assert!(header.details.has_attachments);
}

/// An `encrypted.asc` someone attached to a plain message is a file of theirs: it stays.
#[test]
fn a_plain_messages_pgp_file_stays_an_attachment() {
    let raw = b"From: ana@example.net\r\nTo: bob@example.org\r\nSubject: key\r\n\
MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
--b\r\nContent-Type: text/plain\r\n\r\nThe PGP file you asked for.\r\n\
--b\r\nContent-Type: application/pgp-encrypted; name=\"encrypted.asc\"\r\n\
Content-Disposition: attachment; filename=\"encrypted.asc\"\r\n\r\nVersion: 1\r\n\
--b\r\nContent-Type: application/pgp-signature; name=\"signature.asc\"\r\n\
Content-Disposition: attachment; filename=\"signature.asc\"\r\n\r\nsig\r\n--b--\r\n";
    let parsed = super::parse_body(MessageId(1), raw);
    let names: Vec<_> = parsed
        .attachments
        .iter()
        .flatten()
        .filter_map(|a| a.filename.as_deref())
        .collect();
    assert_eq!(names, ["encrypted.asc", "signature.asc"]);
}

proptest::proptest! {
    /// Outside PGP/MIME, the attachment list is exactly what the MIME parser gives (#1427):
    /// file names that say "pgp" included.
    #[test]
    fn a_plain_mixed_messages_attachments_are_unchanged(
        names in proptest::collection::vec("[a-z]{1,8}(\\.pgp|\\.asc|\\.txt)?", 0..5),
        signed_text in proptest::bool::ANY,
    ) {
        let mut raw = String::from(
            "From: ana@example.net\r\nTo: bob@example.org\r\nSubject: s\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n",
        );
        if signed_text {
            raw.push_str("-----BEGIN PGP SIGNED MESSAGE-----\r\n");
        }
        for name in &names {
            raw.push_str(&format!(
                "--b\r\nContent-Type: application/octet-stream; name=\"{name}\"\r\n\
Content-Disposition: attachment; filename=\"{name}\"\r\n\r\ndata\r\n"
            ));
        }
        raw.push_str("--b--\r\n");
        let expected: Vec<String> = mailcrane_mime::parse_message(raw.as_bytes())
            .expect("parses")
            .attachments
            .into_iter()
            .map(|a| a.part_id)
            .collect();
        let got: Vec<String> = super::parse_body(MessageId(1), raw.as_bytes())
            .attachments
            .unwrap_or_default()
            .into_iter()
            .map(|a| a.part_id)
            .collect();
        proptest::prop_assert_eq!(got.len(), names.len());
        proptest::prop_assert_eq!(got, expected);
    }
}

/// #1654 review: for one message, the names header sync indexes from the
/// server's `BODYSTRUCTURE` are the names the full parse indexes once the
/// body is downloaded: the non-inline files with a name, in part order.
/// The fixture has a file with no disposition (`text/csv`, a named
/// `text/plain` after the body), an RFC 2231 `filename*`, an inline image
/// with a Content-ID in a `related`, a pdf with a Content-ID in the `mixed`
/// and an inline jpeg.
#[test]
fn header_sync_names_match_the_full_parse() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../tests/fixtures");
    let raw = std::fs::read(format!("{dir}/mime/attachment-names-header-sync.eml")).expect("eml");
    let fetch = std::fs::read(format!(
        "{dir}/imap/fetch-bodystructure-attachment-names.imap"
    ))
    .expect("imap");

    let full: Vec<String> = super::parse_body(MessageId(1), &raw)
        .attachments
        .expect("parsed")
        .into_iter()
        .filter(|a| !a.is_inline)
        .filter_map(|a| a.filename)
        .filter(|n| !n.trim().is_empty())
        .collect();

    let (response, _) = mailcrane_imap::parse_response(&fetch).expect("response");
    let mailcrane_imap::parser::Response::Untagged(mailcrane_imap::parser::Untagged::Fetch(d)) =
        response
    else {
        panic!("not a FETCH");
    };
    let header = crate::sync::attachment_names::decode_names(&d.attachment_names.expect("names"));

    assert_eq!(
        full,
        [
            "cid-in-mixed.pdf",
            "budget.csv",
            "notes.txt",
            "R\u{e9}sum\u{e9}.pdf"
        ],
        "the full parse"
    );
    assert_eq!(header, full, "header sync");
}

/// #1405: header sync's guess (a server's `hasAttachment` or `BODYSTRUCTURE`, true here) gives
/// way to what the reader lists once the body is downloaded, and again on a second download:
/// an inline image the HTML shows is no attachment, an iPhone photo beside a plain body is. A
/// "has attachment" rule evaluated after the download reads the same flag (rules for new mail
/// run on the header row, so they still see header sync's guess).
#[test]
fn the_downloaded_body_settles_the_paperclip() {
    let (store, _account, folder) = setup_synced();
    let has_attachment = crate::rules::NewRule {
        account_id: None,
        name: "files".into(),
        enabled: true,
        match_all: true,
        stop_processing: false,
        conditions: vec![crate::rules::RuleCondition::HasAttachment],
        actions: vec![crate::rules::RuleAction::MarkRead],
    };
    for (uid, name, listed) in [
        (1, "inline-cid-only.eml", false),
        (2, "inline-cid-no-disposition.eml", false),
        (3, "mixed-inline-image-ios.eml", true),
        (4, "multipart-mixed-pdf.eml", true),
        // Shown in the folded quote, which is only display state (#1702).
        (5, "reply-chain-quoted-logo.eml", false),
        // The second image with the HTML's Content-ID isn't the one it shows (#1702).
        (6, "inline-cid-duplicate.eml", true),
    ] {
        let id = stored_header(&store, folder, uid);
        let mut guess = store
            .get_message_header(id)
            .expect("read")
            .expect("row")
            .details;
        guess.has_attachments = true;
        store.upsert_message_header(&guess).expect("guess");
        let raw = mime_fixture(name);
        for download in 1..=2 {
            super::save_body(&store, id, Some(imap(folder, uid)), &raw).expect("saved");
            let header = store.get_message_header(id).expect("read").expect("row");
            assert_eq!(header.details.has_attachments, listed, "{name} #{download}");
            let facts = crate::rules::MessageFacts::new(&header, None, 0, false);
            assert_eq!(
                crate::rules::evaluate(&has_attachment, &facts),
                listed,
                "{name}"
            );
        }
    }
}

fn mime_fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/mime/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// #2694 review: the window cap grows by the UIDs stored mail spans, not
/// by how much is stored, so a few old matches far below the rest still
/// cover every message between.
#[test]
fn the_uid_span_covers_sparse_mail() {
    assert_eq!(super::uid_span(&[]), 0);
    assert_eq!(super::uid_span(&[7]), 1);
    assert_eq!(super::uid_span(&[5_000_000, 3, 4_999_999]), 4_999_998);
    assert_eq!(super::uid_span(&[1, u32::MAX]), 4_294_967_295);
}

#[test]
fn a_move_queued_into_a_folder_marked_not_selectable_is_undone_and_reported_once() {
    // #2513: the folder is kept, marked not selectable (#2480), and a move
    // already queued into it would fail at every replay.
    let (store, account, inbox) = setup();
    let nul = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "Arc\0hive".into(),
            display_name: "Arc\0hive".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: Some(UV),
            uidnext: Some(3),
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    let message = stored_header(&store, inbox, 1);
    store
        .queue_op(
            account,
            mailcrane_store::OpKind::Move,
            inbox,
            Some(nul),
            &[mailcrane_store::OpMessage {
                message_id: message,
                uid: 1,
            }],
            100,
        )
        .expect("queue")
        .expect("queued");
    let listed = mailcrane_imap::FolderList {
        folders: vec![mailcrane_imap::ImapFolder {
            raw_name: "INBOX".into(),
            name: "INBOX".into(),
            delimiter: Some('/'),
            attributes: Vec::new(),
            role: Some(FolderRole::Inbox),
            virtual_role: None,
        }],
        skipped: std::iter::once("Arc\0hive".to_owned()).collect(),
    };
    let failed = |events: &Events| {
        events
            .all()
            .iter()
            .filter(|e| {
                matches!(e, CoreEvent::ActionFailed {
                    message_ids, reason: SyncErrorKind::Protocol, ..
                } if *message_ids == [message])
            })
            .count()
    };
    let events = Events::default();
    crate::account::stored::save_listed_folders(&store, account, &listed, &events).expect("save");
    assert_eq!(failed(&events), 1);
    assert_eq!(store.count_pending_ops(account).expect("count"), 0);
    assert_eq!(store.list_messages(inbox, 10, 0).expect("list").len(), 1);
    // The next list reports nothing more.
    let again = Events::default();
    crate::account::stored::save_listed_folders(&store, account, &listed, &again).expect("save");
    assert_eq!(failed(&again), 0);
}
