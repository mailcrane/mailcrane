//! The folder syncs after a wake (#1472, the #1419 review fix): two snoozes
//! wake into two folders, Inbox (A) then Work (B), and A's sync fails. A
//! local database error comes back; A gone lets B sync; any other failure
//! ends the syncs.

use super::*;
use crate::events::{CoreEvent, EventListener};
use crate::snooze::{snooze, wake_due};
use crate::sync::{FolderSyncer, SyncConfig};
use mailcrane_imap::{save_folders, ImapConfig, ImapSecurity, Secret};
use mailcrane_store::{NewAccount, Security};
use mailcrane_testkit::{FakeImap, Fault};
use std::path::Path;
use std::time::Duration;

const USER: &str = "alice@example.org";
const PASSWORD: &str = "s3cret-value";
const NOW: i64 = 1_795_550_400;
const WAKE: i64 = NOW + 12 * 3600;

struct Quiet;

impl EventListener for Quiet {
    fn on_event(&self, _event: CoreEvent) {}
}

fn raw(subject: &str, id: &str) -> Vec<u8> {
    format!(
        "From: Bob <bob@example.net>\r\nTo: alice@example.org\r\nSubject: {subject}\r\n\
         Message-ID: <{id}>\r\n\r\nHello\r\n"
    )
    .into_bytes()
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
    for id in ids {
        let mut syncer =
            FolderSyncer::new(store, &mut session, &Quiet, account, SyncConfig::default());
        Box::pin(syncer.sync_changes(id)).await.expect("sync");
    }
    session.logout().await;
}

async fn sync_snoozes_on(
    imap: &FakeImap,
    store: &Store,
    account: AccountId,
    now: i64,
) -> Result<SnoozeReport, SyncError> {
    let mut session = connect(imap).await;
    let result = Box::pin(sync_snoozes(
        store,
        &mut session,
        &Quiet,
        account,
        now,
        SyncConfig::default(),
    ))
    .await;
    session.logout().await;
    result
}

fn folder(store: &Store, account: AccountId, name: &str) -> FolderId {
    store
        .list_folders(account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.remote_name == name)
        .map(|f| f.id)
        .expect("folder")
}

fn has(store: &Store, folder: FolderId, message_id: &str) -> bool {
    store
        .find_message_by_header(folder, message_id)
        .expect("find")
        .is_some()
}

/// Wakes what is due and acknowledges the notices, as the app does (#1350).
fn wake_acked(store: &Store, now: i64) -> usize {
    let woken = wake_due(store, now, &Quiet).expect("wake");
    let ids: Vec<i64> = woken.iter().map(|w| w.notice_id).collect();
    crate::snooze::ack_woken(store, &ids).expect("ack");
    woken.len()
}

/// Lunch (from the Inbox) and Tea (from Work) snoozed on the server, Lunch
/// due first, both now due; and News, new in Work on the server, which only
/// a sync of Work brings in. The store is a file at `path`, so a test can
/// add a trigger through its own connection.
async fn two_due(path: &Path) -> (FakeImap, Store, AccountId, FolderId, FolderId) {
    let imap = FakeImap::builder()
        .user(USER, PASSWORD)
        .folder("INBOX", vec![raw("Lunch", "lunch@example.net")])
        .folder("Work", vec![raw("Tea", "tea@example.net")])
        .start()
        .await
        .expect("imap");
    let store = Store::open(path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: USER.into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: USER.into(),
        })
        .expect("account");
    Box::pin(sync_all(&imap, &store, account)).await;
    let inbox = folder(&store, account, "INBOX");
    let work = folder(&store, account, "Work");
    let lunch = store
        .find_message_by_header(inbox, "lunch@example.net")
        .expect("find")
        .expect("lunch");
    let tea = store
        .find_message_by_header(work, "tea@example.net")
        .expect("find")
        .expect("tea");
    snooze(&store, &[lunch], WAKE, &Quiet).expect("snooze lunch");
    snooze(&store, &[tea], WAKE + 60, &Quiet).expect("snooze tea");
    Box::pin(sync_snoozes_on(&imap, &store, account, NOW))
        .await
        .expect("snoozed on the server");
    Box::pin(sync_all(&imap, &store, account)).await;
    assert_eq!(wake_acked(&store, WAKE + 120), 2);
    // Inbox's wake comes first, so its folder lands first.
    let due: Vec<&str> = store
        .list_snoozes(Some(account))
        .expect("list")
        .iter()
        .map(|s| if s.wake_at == WAKE { "lunch" } else { "tea" })
        .collect();
    assert_eq!(due, ["lunch", "tea"]);
    imap.mailbox()
        .deliver("Work", raw("News", "news@example.net"))
        .await;
    assert!(!has(&store, work, "news@example.net"));
    (imap, store, account, inbox, work)
}

/// A server on `imap`'s messages with `faults`.
async fn with_faults(imap: &FakeImap, faults: Vec<Fault>) -> FakeImap {
    let mut builder = FakeImap::builder().user(USER, PASSWORD).mailbox(imap.mailbox());
    for fault in faults {
        builder = builder.fault(fault);
    }
    builder.start().await.expect("imap")
}

/// A trigger on the stored sync state of `folder`, a write only its folder
/// sync makes (the wake's moves don't).
fn on_sync_state(path: &Path, folder: FolderId, action: &str) {
    rusqlite::Connection::open(path)
        .expect("db")
        .execute_batch(&format!(
            "CREATE TRIGGER on_sync_state BEFORE UPDATE OF uidnext ON folders \
             WHEN NEW.id = {} BEGIN SELECT RAISE({action}); END;",
            folder.0
        ))
        .expect("trigger");
}

#[tokio::test]
async fn scout() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("m.db");
    let (imap, store, account, inbox, work) = Box::pin(two_due(&path)).await;
    let second = with_faults(&imap, Vec::new()).await;
    let report = Box::pin(sync_snoozes_on(&second, &store, account, WAKE + 180))
        .await
        .expect("ok");
    eprintln!("SCOUT {:?}", second.received_commands().await);
    eprintln!("SCOUTSEL {:?}", second.selected_folders().await);
    assert_eq!(report.synced, vec![inbox, work]);
    assert!(has(&store, work, "news@example.net"));
}
