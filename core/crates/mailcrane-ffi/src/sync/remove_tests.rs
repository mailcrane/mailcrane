//! Removing an account through the engine (#1452): its live updates stop,
//! its reused connection closes, and nothing more is heard from it, while
//! the other accounts keep running. Against the fake IMAP server.

use super::prefetch_tests::{imap_engine, on_wifi, raws, runtime_for_fakes};
use super::tests::{Collect, Platform};
use super::*;
use crate::account::RemoveAccountFailure;
use crate::secrets::{install_secret_store, PlatformSecretStore};
use mailcrane_core::secrets::{Secret, SecretStore};
use mailcrane_store::{NewAccount, NewFolder};
use mailcrane_testkit::{FakeImap, Fault, MemorySecretStore};
use std::time::Instant;

const HANG_GUARD: Duration = Duration::from_secs(60);

pub(super) fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < HANG_GUARD, "{what}: not done");
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn fake(runtime: &tokio::runtime::Runtime, user: &str) -> FakeImap {
    runtime.block_on(async {
        FakeImap::builder()
            .user(user, "pw")
            .folder("INBOX", raws(2))
            .start()
            .await
            .expect("fake imap")
    })
}

/// An IMAP account on `imap` with its inbox, and its password in `platform`.
pub(super) fn add_account(
    store: &Store,
    imap: &FakeImap,
    user: &str,
    platform: &Platform,
) -> (AccountId, FolderId) {
    let account = store
        .insert_account(&NewAccount {
            display_name: user.into(),
            email: user.into(),
            imap_host: "localhost".into(),
            imap_port: imap.addr().port(),
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: user.into(),
        })
        .expect("account");
    let inbox = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "INBOX".into(),
            delimiter: Some("/".into()),
            role: Some(FolderRole::Inbox),
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    platform
        .put(
            SecretKey::account_password(account.0).as_str().to_owned(),
            b"pw".to_vec(),
        )
        .expect("password");
    (account, inbox)
}

/// An engine with quick back-off, so a loop that kept retrying would show
/// within the test.
pub(super) fn engine(path: &str, imap: &FakeImap, collect: Arc<Collect>) -> Arc<SyncEngine> {
    let mut engine = SyncEngine::new(path.to_owned(), collect);
    let config = &mut Arc::get_mut(&mut engine)
        .expect("only reference")
        .live_config;
    config.backoff_min = Duration::from_millis(50);
    config.backoff_max = Duration::from_millis(200);
    config.jitter = false;
    // Every fake server in the process shares one certificate.
    *engine.extra_root_cert.lock().expect("lock") = Some(imap.root_cert_der().to_vec());
    engine
}

pub(super) fn commands(runtime: &tokio::runtime::Runtime, imap: &FakeImap, name: &str) -> usize {
    runtime
        .block_on(imap.received_commands())
        .iter()
        .filter(|c| *c == name)
        .count()
}

fn sync_errors_for(collect: &Collect, account: AccountId) -> usize {
    collect
        .0
        .lock()
        .expect("lock")
        .iter()
        .filter(
            |e| matches!(e, CoreEvent::SyncError { account_id, .. } if *account_id == account.0),
        )
        .count()
}

fn changed(collect: &Collect, folder: FolderId) -> bool {
    collect
        .0
        .lock()
        .expect("lock")
        .iter()
        .any(|e| matches!(e, CoreEvent::MessagesChanged { folder_id } if *folder_id == folder.0))
}

#[test]
fn removing_an_account_stops_its_live_updates_and_closes_its_connection_but_not_the_others() {
    let runtime = runtime_for_fakes();
    let imap_a = fake(&runtime, "alice@example.org");
    let imap_b = fake(&runtime, "bob@example.org");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("r.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let platform = Arc::new(Platform::default());
    let (a, inbox_a) = add_account(&store, &imap_a, "alice@example.org", &platform);
    let (b, inbox_b) = add_account(&store, &imap_b, "bob@example.org", &platform);
    let collect = Arc::new(Collect::default());
    let engine = engine(&path, &imap_a, collect.clone());
    install_secret_store(platform.clone());
    // Tests running alongside install stores of their own, which only know
    // `account/1/password`: b's login puts this test's store back and tries
    // again.
    let reinstall = || install_secret_store(platform.clone());

    assert_eq!(engine.start_live_updates(a.0), Ok(()));
    assert_eq!(engine.start_live_updates(b.0), Ok(()));
    let uids = |f: FolderId| store.list_uids(f).map(|u| u.len()).unwrap_or(0);
    wait_for("both idle", || {
        for id in [a.0, b.0] {
            if engine.live_finished(id) == Some(true) {
                reinstall();
                let _ = engine.start_live_updates(id);
            }
        }
        uids(inbox_a) == 2
            && uids(inbox_b) == 2
            && commands(&runtime, &imap_a, "IDLE") >= 1
            && commands(&runtime, &imap_b, "IDLE") >= 1
    });
    // A reused connection for each account: open one message of each.
    let first = |f: FolderId| store.list_messages(f, 10, 0).expect("list")[0].id.0;
    let fetch = |id: i64| {
        let mut result = engine.fetch_body(id);
        for _ in 0..50 {
            if result != Err(failed(events::SyncErrorKind::Auth)) {
                break;
            }
            reinstall();
            result = engine.fetch_body(id);
        }
        result
    };
    assert_eq!(fetch(first(inbox_a)), Ok(()));
    assert_eq!(fetch(first(inbox_b)), Ok(()));
    assert!(engine.pool.is_open(a) && engine.pool.is_open(b));
    let b_connections = imap_b.connections_accepted();
    let (a_connections, a_logouts) = (
        imap_a.connections_accepted(),
        commands(&runtime, &imap_a, "LOGOUT"),
    );

    // Removed with a store of its own: the process-wide one is shared with
    // tests running alongside, whose `account/1/password` must stay.
    let secrets = MemorySecretStore::new();
    let key = SecretKey::account_password(a.0);
    secrets
        .put(&key, &Secret::new(b"pw".to_vec()))
        .expect("put");
    let started = Instant::now();
    assert_eq!(engine.remove_account_using(&secrets, a.0), Ok(()));
    assert!(started.elapsed() < HANG_GUARD);
    assert!(secrets.get(&key).expect("get").is_none());

    // The server saw both of a's connections log out: live updates and the
    // reused one.
    assert_eq!(commands(&runtime, &imap_a, "LOGOUT"), a_logouts + 2);
    assert!(!engine.pool.has_slot(a), "the slot is forgotten");
    assert_eq!(engine.holds_account(a.0), (false, false));
    assert!(store.get_account(a).expect("read").is_none());
    assert!(store.list_folders(a).expect("folders").is_empty());

    // New mail for both: only b hears of it, by push on its old connection.
    collect.0.lock().expect("lock").clear();
    runtime.block_on(imap_a.mailbox().deliver("INBOX", raws(3)[2].clone()));
    runtime.block_on(imap_b.mailbox().deliver("INBOX", raws(3)[2].clone()));
    wait_for("b's change", || {
        uids(inbox_b) == 3 && changed(&collect, inbox_b)
    });
    assert_eq!(imap_b.connections_accepted(), b_connections);
    assert!(engine.pool.is_open(b), "b's reused connection is kept");
    assert_eq!(commands(&runtime, &imap_b, "LOGOUT"), 0);
    // Well past the back-off a loop for a would retry on.
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(sync_errors_for(&collect, a), 0);
    assert_eq!(
        imap_a.connections_accepted(),
        a_connections,
        "a never connected again"
    );

    // A second removal finds nothing and leaves b alone.
    assert_eq!(
        engine.remove_account_using(&secrets, a.0),
        Err(RemoveAccountFailure::NotFound)
    );
    assert!(engine.pool.is_open(b));
    assert!(engine.holds_account(b.0).0);
    engine.stop_live_updates(b.0);
}

#[test]
fn a_live_thread_that_outlives_its_account_ends_at_its_next_connect() {
    // A start that raced the removal: the row goes while the thread still
    // runs, without the engine's stop.
    let runtime = runtime_for_fakes();
    let imap = fake(&runtime, "alice@example.org");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("r.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let platform = Arc::new(Platform::default());
    let (a, inbox) = add_account(&store, &imap, "alice@example.org", &platform);
    let collect = Arc::new(Collect::default());
    let engine = engine(&path, &imap, collect.clone());
    install_secret_store(platform);

    assert_eq!(engine.start_live_updates(a.0), Ok(()));
    wait_for("idle", || {
        store.list_uids(inbox).map(|u| u.len()).unwrap_or(0) == 2
            && commands(&runtime, &imap, "IDLE") >= 1
    });
    let secrets = MemorySecretStore::new();
    assert_eq!(
        crate::account::remove_account_with(&path, &secrets, a.0),
        Ok(())
    );
    runtime.block_on(imap.mailbox().deliver("INBOX", raws(3)[2].clone()));

    wait_for("the thread ends", || {
        engine.live_finished(a.0) == Some(true)
    });
    let errors = sync_errors_for(&collect, a);
    assert!(errors >= 1, "the failure is reported");
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(sync_errors_for(&collect, a), errors, "and never retried");
    assert!(store.list_folders(a).expect("folders").is_empty());
}

#[test]
fn a_failed_removal_keeps_the_account_and_its_connection() {
    let runtime = runtime_for_fakes();
    let imap = fake(&runtime, "alice@example.org");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("r.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let platform = Arc::new(Platform::default());
    let (a, inbox) = add_account(&store, &imap, "alice@example.org", &platform);
    let engine = engine(&path, &imap, Arc::new(Collect::default()));
    install_secret_store(platform);
    assert_eq!(engine.sync_folder(inbox.0), Ok(2));
    let message = store.list_messages(inbox, 10, 0).expect("list")[0].id.0;
    assert_eq!(engine.fetch_body(message), Ok(()));
    assert!(engine.pool.is_open(a));
    // The sync's own connection logged out already.
    let logouts = commands(&runtime, &imap, "LOGOUT");

    let secrets = MemorySecretStore::new();
    secrets.fail_with(Some(mailcrane_core::secrets::SecretError::Unavailable));
    assert_eq!(
        engine.remove_account_using(&secrets, a.0),
        Err(RemoveAccountFailure::Storage)
    );
    assert!(store.get_account(a).expect("read").is_some());
    assert!(engine.pool.is_open(a));
    assert_eq!(commands(&runtime, &imap, "LOGOUT"), logouts);
    assert!(!engine.holds_account(a.0).0, "none were started");

    // With live updates running: they stay stopped, and nothing connects
    // again. The app starts them at its next foreground (#1489 review).
    assert_eq!(engine.start_live_updates(a.0), Ok(()));
    wait_for("idle", || commands(&runtime, &imap, "IDLE") >= 1);
    assert_eq!(
        engine.remove_account_using(&secrets, a.0),
        Err(RemoveAccountFailure::Storage)
    );
    let logins = imap.connections_accepted();
    assert!(!engine.holds_account(a.0).0, "live updates stay stopped");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        imap.connections_accepted(),
        logins,
        "nothing connected again"
    );

    // An account with no live updates and no connection: removed all the
    // same, and nothing is left of it in the engine.
    secrets.fail_with(None);
    engine.close_connections(CloseReason::Background);
    assert_eq!(engine.remove_account_using(&secrets, a.0), Ok(()));
    assert_eq!(engine.holds_account(a.0), (false, false));
    assert_eq!(
        engine.remove_account_using(&secrets, a.0),
        Err(RemoveAccountFailure::NotFound)
    );
}

#[test]
fn removing_an_account_stops_its_background_download() {
    let runtime = runtime_for_fakes();
    // Every command takes 60 ms: 200 bodies are 10 batches, so the download
    // still runs when the removal comes.
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(300))
            .fault(Fault::Delay(Duration::from_millis(60)))
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (engine, path, folder) = imap_engine(&dir, &imap);
    let store = Store::open(&path).expect("store");
    let account = store
        .get_folder(folder)
        .expect("read")
        .expect("folder")
        .details
        .account_id;
    assert_eq!(engine.sync_folder(folder.0), Ok(200));
    let uid_fetches = || commands(&runtime, &imap, "UID FETCH");
    let synced = uid_fetches();
    engine.set_device_conditions(on_wifi());
    engine.prefetch_after_sync(folder);
    wait_for("the first batch", || uid_fetches() > synced);
    assert!(engine.prefetch.holds(account));

    let secrets = MemorySecretStore::new();
    assert_eq!(engine.remove_account_using(&secrets, account.0), Ok(()));
    assert!(
        !engine.prefetch.holds(account),
        "no download thread is left"
    );
    assert!(!engine.pool.has_slot(account), "and no slot");
    assert_eq!(engine.holds_account(account.0), (false, false));
    assert!(store.get_account(account).expect("read").is_none());
    // No batch after the removal.
    let fetches = uid_fetches();
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(uid_fetches(), fetches);
    assert!(!engine.pool.has_slot(account));
    assert_eq!(engine.holds_account(account.0), (false, false));
}
