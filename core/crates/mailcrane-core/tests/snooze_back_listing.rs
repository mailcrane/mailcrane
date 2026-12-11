//! Where a woken message shows before its move back (#1840), and snoozes on
//! an account with no snooze replay (#1918), through the core's `wake_due`,
//! `unsnooze` and `learn_from_keywords`.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::events::{CoreEvent, EventListener};
use mailcrane_core::snooze::{
    format_keyword, learn_from_keywords, snooze, sync_snoozes, unsnooze, wake_due,
};
use mailcrane_core::sync::{FolderSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret, Session};
use mailcrane_store::{
    AccountId, Flags, FolderId, FolderRole, MessageId, NewAccount, NewFolder, NewMessageHeader,
    OpKind, Security, Store,
};
use mailcrane_testkit::FakeImap;
use std::sync::Mutex;
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";
const NOW: i64 = 1_795_550_400; // 2026-11-24 20:00 UTC
const WAKE: i64 = NOW + 12 * 3600;

/// Records the folders of `MessagesChanged` events.
#[derive(Default)]
struct Changed(Mutex<Vec<FolderId>>);

impl EventListener for Changed {
    fn on_event(&self, event: CoreEvent) {
        if let CoreEvent::MessagesChanged { folder_id } = event {
            self.0.lock().expect("lock").push(folder_id);
        }
    }
}

impl Changed {
    fn take(&self) -> Vec<FolderId> {
        let mut v = std::mem::take(&mut *self.0.lock().expect("lock"));
        v.sort();
        v
    }
}

fn new_account(email: &str) -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: email.into(),
        imap_host: "localhost".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "localhost".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: email.into(),
    }
}

async fn connect(imap: &FakeImap) -> Session {
    let mut config = ImapConfig::new("localhost", imap.addr().port(), ImapSecurity::ImplicitTls)
        .with_extra_root_cert(imap.root_cert_der().to_vec());
    config.command_timeout = Duration::from_millis(500);
    Session::connect(&config, USER, &Secret::new(PASSWORD))
        .await
        .expect("connects")
}

async fn sync_all(imap: &FakeImap, store: &Store, account: AccountId) {
    let mut session = connect(imap).await;
    let listed = session.list_folders().await.expect("list");
    let ids = save_folders(store, account, &listed).expect("save");
    let quiet = Changed::default();
    for id in ids {
        let mut syncer =
            FolderSyncer::new(store, &mut session, &quiet, account, SyncConfig::default());
        syncer.sync_folder(id).await.expect("sync");
    }
    session.logout().await;
}

async fn run_sync(imap: &FakeImap, store: &Store, account: AccountId, now: i64) {
    let mut session = connect(imap).await;
    Box::pin(sync_snoozes(
        store,
        &mut session,
        &Changed::default(),
        account,
        now,
        SyncConfig::default(),
    ))
    .await
    .expect("sync snoozes");
    session.logout().await;
}

fn folder_named(store: &Store, account: AccountId, name: &str) -> FolderId {
    store
        .list_folders(account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.remote_name == name)
        .map(|f| f.id)
        .expect("folder")
}

fn visible(store: &Store, folder: FolderId) -> Vec<(MessageId, bool)> {
    store
        .list_messages(folder, 100, 0)
        .expect("list")
        .into_iter()
        .map(|m| (m.id, m.details.flags.seen))
        .collect()
}

/// #1840 end to end on IMAP: snoozed and moved to Snoozed on the server,
/// then woken with no server reachable. `wake_due` tells the Inbox and
/// Snoozed they changed, and the Inbox lists the message, unread. Once
/// `sync_snoozes` moves it and the Inbox syncs, the Inbox lists exactly one
/// copy, the server's.
#[tokio::test]
async fn offline_a_woken_message_is_in_the_inbox_and_once_after_the_sync() {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder(
            "INBOX",
            vec![b"From: Bob <bob@example.net>\r\nSubject: Lunch\r\n\
                   Message-ID: <lunch@example.net>\r\n\r\nHello\r\n"
                .to_vec()],
        )
        .start()
        .await
        .expect("imap");
    imap.mailbox().add_flag("INBOX", 1, "\\Seen").await;
    let store = Store::open_in_memory().expect("store");
    let account = store.insert_account(&new_account(USER)).expect("account");
    sync_all(&imap, &store, account).await;
    let inbox = folder_named(&store, account, "INBOX");
    let message = visible(&store, inbox)[0].0;
    snooze(&store, &[message], WAKE, &Changed::default()).expect("snooze");
    run_sync(&imap, &store, account, NOW).await;
    sync_all(&imap, &store, account).await;
    let snoozed = folder_named(&store, account, "Snoozed");
    let parked = visible(&store, snoozed);
    assert_eq!(parked.len(), 1);
    assert!(visible(&store, inbox).is_empty());

    // Offline from here: no server call until `run_sync`.
    let changed = Changed::default();
    assert_eq!(wake_due(&store, WAKE, &changed).expect("wake").len(), 1);
    let mut expected = vec![inbox, snoozed];
    expected.sort();
    assert_eq!(changed.take(), expected, "the Inbox refreshes too");
    assert_eq!(visible(&store, inbox), [(parked[0].0, false)]);
    assert!(visible(&store, snoozed).is_empty());
    assert_eq!(store.count_unread(inbox).expect("count"), 1);

    run_sync(&imap, &store, account, WAKE).await;
    sync_all(&imap, &store, account).await;
    assert_eq!(imap.mailbox().messages("INBOX").await.len(), 1);
    let back = visible(&store, inbox);
    assert_eq!(back.len(), 1, "one copy, never two: {back:?}");
    assert_ne!(back[0].0, parked[0].0, "the server's copy");
    assert_eq!(store.count_unread(inbox).expect("count"), 1);
}

/// A JMAP account with an Inbox and a Snoozed mailbox, and `HEADER` read in
/// Snoozed carrying a wake keyword another install set.
fn jmap_in_snoozed(store: &Store) -> (AccountId, FolderId, FolderId, MessageId) {
    let account = store
        .insert_jmap_account(
            &new_account("j@example.org"),
            "https://jmap.example.org/session",
        )
        .expect("account");
    in_snoozed(store, account)
}

/// An Inbox and a Snoozed folder for `account`, and a read message in
/// Snoozed carrying a wake keyword: (account, Inbox, Snoozed, message).
fn in_snoozed(store: &Store, account: AccountId) -> (AccountId, FolderId, FolderId, MessageId) {
    let mut ids = Vec::new();
    for (name, role) in [("Inbox", Some(FolderRole::Inbox)), ("Snoozed", None)] {
        ids.push(
            store
                .upsert_folder(&NewFolder {
                    account_id: account,
                    remote_name: name.into(),
                    display_name: name.into(),
                    delimiter: Some("/".into()),
                    role,
                    uidvalidity: Some(1),
                    uidnext: Some(100),
                    highestmodseq: None,
                    is_subscribed: true,
                    selectable: true,
                    virtual_role: None,
                })
                .expect("folder"),
        );
    }
    let keyword = format_keyword(WAKE).expect("keyword");
    let message = store
        .upsert_message_header(&NewMessageHeader {
            folder_id: ids[1],
            uid: 7,
            message_id_header: Some("<lunch@example.net>".into()),
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "Lunch".into(),
            from_name: Some("Bob".into()),
            from_addr: Some("bob@example.net".into()),
            to_json: "[]".into(),
            cc_json: "[]".into(),
            date: NOW,
            internal_date: NOW,
            size: 100,
            flags: Flags {
                seen: true,
                ..Flags::default()
            },
            keywords_json: format!("[\"{keyword}\"]"),
            has_attachments: false,
            snippet: String::new(),
            attachment_names: None,
        })
        .expect("message");
    (account, ids[0], ids[1], message)
}

/// #1918 criterion 5: on a JMAP account a wake keyword in Snoozed makes no
/// snooze (the install that set it wakes it), so `wake_due` queues nothing.
#[test]
fn a_jmap_account_learns_no_snooze_from_keywords() {
    let store = Store::open_in_memory().expect("store");
    let (account, _, _, _) = jmap_in_snoozed(&store);
    assert_eq!(learn_from_keywords(&store, account).expect("learn"), 0);
    assert!(wake_due(&store, WAKE + 60, &Changed::default())
        .expect("wake")
        .is_empty());
    assert!(store.list_snoozes(None).expect("list").is_empty());
    assert!(store.pending_ops(account).expect("ops").is_empty());
}

/// #1918: a JMAP snooze made from Snoozed, then unsnoozed: the move back is
/// queued with no "mark unread", the snooze is gone, and both Snoozed and
/// the Inbox are told they changed; the Inbox lists it at once (#1840).
#[test]
fn a_jmap_unsnooze_from_snoozed_queues_the_move_back() {
    let store = Store::open_in_memory().expect("store");
    let (account, inbox, snoozed, message) = jmap_in_snoozed(&store);
    snooze(&store, &[message], WAKE, &Changed::default()).expect("snooze");
    let changed = Changed::default();
    assert_eq!(
        unsnooze(&store, &[message], NOW, &changed).expect("unsnooze"),
        [account]
    );
    let mut expected = vec![inbox, snoozed];
    expected.sort();
    assert_eq!(changed.take(), expected);
    assert!(store.list_snoozes(None).expect("list").is_empty());
    let ops: Vec<(OpKind, FolderId, Option<FolderId>)> = store
        .pending_ops(account)
        .expect("ops")
        .into_iter()
        .map(|o| (o.kind, o.folder_id, o.dest_folder_id))
        .collect();
    assert_eq!(ops, [(OpKind::Move, snoozed, Some(inbox))]);
    assert_eq!(visible(&store, inbox), [(message, true)]);
    assert!(visible(&store, snoozed).is_empty());
}

/// #1918 criterion 1 through `wake_due`: the JMAP wake of a message snoozed
/// from Snoozed leaves no snooze, queues the move back, and tells the Inbox.
#[test]
fn a_jmap_wake_from_snoozed_is_finished_on_the_device() {
    let store = Store::open_in_memory().expect("store");
    let (account, inbox, snoozed, message) = jmap_in_snoozed(&store);
    snooze(&store, &[message], WAKE, &Changed::default()).expect("snooze");
    let changed = Changed::default();
    assert_eq!(wake_due(&store, WAKE, &changed).expect("wake").len(), 1);
    let mut expected = vec![inbox, snoozed];
    expected.sort();
    assert_eq!(changed.take(), expected);
    assert!(store.list_snoozes(None).expect("list").is_empty());
    assert_eq!(store.accounts_with_server_work().expect("work"), [account]);
    assert_eq!(visible(&store, inbox), [(message, false)]);
}

/// #1840 review: the woken message, listed by the Inbox until its move back,
/// snoozed again from there. The move back is undone, with its "mark
/// unread" (#1931 review), so it stays in Snoozed, shown and read as it was,
/// and leaves the Inbox; both folders are told.
#[test]
fn a_jmap_message_snoozed_again_after_its_wake_stays_in_snoozed() {
    let store = Store::open_in_memory().expect("store");
    let (account, inbox, snoozed, message) = jmap_in_snoozed(&store);
    snooze(&store, &[message], WAKE, &Changed::default()).expect("snooze");
    wake_due(&store, WAKE, &Changed::default()).expect("wake");
    assert_eq!(visible(&store, inbox), [(message, false)]);

    let changed = Changed::default();
    snooze(&store, &[message], WAKE + 86_400, &changed).expect("snooze again");
    let mut expected = vec![inbox, snoozed];
    expected.sort();
    assert_eq!(changed.take(), expected);
    assert!(visible(&store, inbox).is_empty());
    assert_eq!(visible(&store, snoozed), [(message, true)]);
    let ops: Vec<OpKind> = store
        .pending_ops(account)
        .expect("ops")
        .into_iter()
        .map(|o| o.kind)
        .collect();
    assert!(ops.is_empty(), "the move back is undone: {ops:?}");
    let left = store.list_snoozes(None).expect("list");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].wake_at, WAKE + 86_400);
}

/// #1840 review (found while there): on IMAP, a message snoozed from Snoozed
/// and unsnoozed before the snooze reached the server has no move back to
/// wait for, so it stays shown in Snoozed rather than hidden for good.
#[test]
fn an_imap_unsnooze_before_the_server_saw_the_snooze_leaves_it_shown() {
    let store = Store::open_in_memory().expect("store");
    let account = store
        .insert_account(&new_account("i@example.org"))
        .expect("account");
    let (_, _, snoozed, message) = in_snoozed(&store, account);
    snooze(&store, &[message], WAKE, &Changed::default()).expect("snooze");
    unsnooze(&store, &[message], NOW, &Changed::default()).expect("unsnooze");
    assert!(store.list_snoozes(None).expect("list").is_empty());
    assert_eq!(visible(&store, snoozed), [(message, true)]);
}
