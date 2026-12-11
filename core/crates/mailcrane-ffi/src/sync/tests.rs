//! The FFI sync calls end to end against the fake IMAP server.

use super::*;
use crate::secrets::{install_for_test, PlatformSecretStore, SecretStoreError};
use mailcrane_store::{FolderId, NewAccount, NewFolder};
use mailcrane_testkit::FakeImap;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Platform(Mutex<HashMap<String, Vec<u8>>>);

impl PlatformSecretStore for Platform {
    fn put(&self, key: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
        self.0
            .lock()
            .map_err(|_| SecretStoreError::Unavailable)?
            .insert(key, value);
        Ok(())
    }
    fn get(&self, key: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        Ok(self
            .0
            .lock()
            .map_err(|_| SecretStoreError::Unavailable)?
            .get(&key)
            .cloned())
    }
    fn delete(&self, key: String) -> Result<(), SecretStoreError> {
        self.0
            .lock()
            .map_err(|_| SecretStoreError::Unavailable)?
            .remove(&key);
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Collect(pub(super) Mutex<Vec<CoreEvent>>);

impl CoreEventListener for Collect {
    fn on_event(&self, event: CoreEvent) {
        if let Ok(mut events) = self.0.lock() {
            events.push(event);
        }
    }
}

#[test]
fn sync_load_older_and_fetch_body_through_the_ffi() {
    // The fake server needs a runtime of its own that keeps running while the
    // engine blocks this thread.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let raws: Vec<Vec<u8>> = (1..=300)
        .map(|n| format!("Subject: Message {n}\r\n\r\nBody {n}\r\n").into_bytes())
        .collect();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws)
            .start()
            .await
            .expect("fake imap")
    });

    let path = std::env::temp_dir().join(format!("mailcrane-ffi-sync-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: imap.addr().port(),
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "alice@example.org".into(),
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
    drop(store);

    let platform = Arc::new(Platform::default());
    platform
        .put(
            SecretKey::account_password(account.0).as_str().to_owned(),
            b"pw".to_vec(),
        )
        .expect("password");
    let _lease = install_for_test(platform);

    let collect = Arc::new(Collect::default());
    let engine = SyncEngine::new(path.to_string_lossy().into_owned(), collect.clone());
    *engine.extra_root_cert.lock().expect("lock") = Some(imap.root_cert_der().to_vec());

    // Listing folders keeps the existing row (and its id) for INBOX.
    assert_eq!(engine.refresh_folders(account.0), Ok(Some(folder.0)));
    assert_eq!(
        engine.refresh_folders(9999),
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::NotFound
        })
    );

    assert_eq!(engine.sync_folder(folder.0), Ok(200));
    assert_eq!(engine.load_older(folder.0, 200), Ok(100));
    let store = Store::open(&path).expect("store");
    assert_eq!(store.list_uids(folder).expect("uids").len(), 300);
    let message = store
        .list_messages(folder, 1, 0)
        .expect("page")
        .pop()
        .expect("a message");
    drop(store);

    assert_eq!(engine.fetch_body(message.id.0), Ok(()));
    let store = Store::open(&path).expect("store");
    assert!(store.get_body(message.id).expect("body").is_some());

    let events = collect.0.lock().expect("lock").clone();
    assert!(events
        .iter()
        .any(|e| matches!(e, CoreEvent::MessagesChanged { folder_id } if *folder_id == folder.0)));

    // Message actions (M1-14): applied at once, then replayed on the server.
    let uid = message.details.uid;
    assert_eq!(
        engine.apply_action(vec![message.id.0], crate::actions::MessageAction::Flag),
        Ok(Some(account.0))
    );
    assert_eq!(engine.mark_read(message.id.0), Ok(()));
    let store = Store::open(&path).expect("store");
    assert_eq!(store.count_pending_ops(account).expect("count"), 2);
    drop(store);
    assert_eq!(engine.replay_actions(account.0), Ok(0));
    let mut flags = runtime
        .block_on(imap.mailbox().flags("INBOX", uid))
        .expect("on the server");
    flags.sort();
    assert_eq!(flags, ["\\Flagged", "\\Seen"]);
    // Nothing queued: no connection at all.
    assert_eq!(engine.replay_actions(account.0), Ok(0));
    assert_eq!(
        engine.apply_action(vec![9999], crate::actions::MessageAction::Flag),
        Err(crate::actions::ActionFailure::NotFound)
    );
    assert_eq!(
        engine.apply_action(vec![message.id.0], crate::actions::MessageAction::Archive),
        Err(crate::actions::ActionFailure::NoArchiveFolder)
    );

    // Unknown ids are errors, not panics.
    assert_eq!(
        engine.sync_folder(9999),
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::NotFound
        })
    );
    // A message that isn't stored is gone, not a folder (#748).
    assert_eq!(
        engine.fetch_body(9999),
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::MessageGone
        })
    );
    let _ = std::fs::remove_file(&path);
}

/// How long a test waits for something that should take milliseconds,
/// only a hang guard: a busy machine (a Gradle build, disk or memory
/// pressure) can stall the fake server for seconds (#409). Latencies are
/// checked by what happened, not by a short limit (#673): a change by push
/// arrives on the one connection long before a poll (5 min) or an IDLE
/// renewal (10 min) could bring it, and a stop sends DONE and LOGOUT.
const HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(60);

/// Waits up to `limit` for `done`.
fn wait_for(limit: std::time::Duration, mut done: impl FnMut() -> bool) -> std::time::Duration {
    let started = std::time::Instant::now();
    while !done() {
        assert!(started.elapsed() < limit, "not done within {limit:?}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    started.elapsed()
}

#[test]
fn live_updates_start_once_deliver_and_stop_through_the_ffi() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let raws: Vec<Vec<u8>> = (1..=2)
        .map(|n| format!("Subject: Message {n}\r\n\r\nBody {n}\r\n").into_bytes())
        .collect();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws)
            .start()
            .await
            .expect("fake imap")
    });

    let path = std::env::temp_dir().join(format!("mailcrane-ffi-live-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: imap.addr().port(),
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    let inbox = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "INBOX".into(),
            delimiter: Some("/".into()),
            role: Some(mailcrane_store::FolderRole::Inbox),
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");

    let platform = Arc::new(Platform::default());
    platform
        .put(
            SecretKey::account_password(account.0).as_str().to_owned(),
            b"pw".to_vec(),
        )
        .expect("password");
    let _lease = install_for_test(platform);

    let collect = Arc::new(Collect::default());
    let engine = SyncEngine::new(path.to_string_lossy().into_owned(), collect.clone());
    *engine.extra_root_cert.lock().expect("lock") = Some(imap.root_cert_der().to_vec());
    let uids = || store.list_uids(inbox).map(|u| u.len()).unwrap_or(0);
    let idles = || {
        runtime
            .block_on(imap.received_commands())
            .iter()
            .filter(|c| *c == "IDLE")
            .count()
    };

    assert_eq!(engine.account_ids(), Ok(vec![account.0]));

    // Idempotent: two starts, one connection.
    assert_eq!(engine.start_live_updates(account.0), Ok(()));
    assert_eq!(engine.start_live_updates(account.0), Ok(()));
    wait_for(HANG_GUARD, || uids() == 2 && idles() >= 1);
    assert_eq!(imap.connections_accepted(), 1);

    collect.0.lock().expect("lock").clear();
    let idles_before_3 = idles();
    runtime.block_on(
        imap.mailbox()
            .deliver("INBOX", b"Subject: Message 3\r\n\r\nBody 3\r\n".to_vec()),
    );
    wait_for(HANG_GUARD, || {
        uids() == 3
            && collect.0.lock().expect("lock").iter().any(
                |e| matches!(e, CoreEvent::MessagesChanged { folder_id } if *folder_id == inbox.0),
            )
    });
    assert_eq!(imap.connections_accepted(), 1, "by push, not a reconnect");
    // Back in IDLE after message 3's sync (#1939), so message 4 arrives
    // while the loop idles, not while it is still syncing.
    wait_for(HANG_GUARD, || idles() > idles_before_3);

    // One writer per account (issue #282): while an app sync holds the
    // account's lock, new mail seen by IDLE waits instead of writing
    // alongside it, and is stored once the lock is free.
    let writing = engine.account_lock(account);
    let guard = writing.lock();
    runtime.block_on(
        imap.mailbox()
            .deliver("INBOX", b"Subject: Message 4\r\n\r\nBody 4\r\n".to_vec()),
    );
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(uids(), 3, "live updates wrote while the account was locked");
    // The IDLE message 4 interrupted was counted before the lock was taken,
    // and the next one only comes after message 4's sync, which waits for
    // the lock: any IDLE counted from here on is that next one.
    let idles_before_stop = idles();
    drop(guard);
    wait_for(HANG_GUARD, || uids() == 4);
    // The row is stored before the sync's rules, threading and listener
    // are done; a stop then can't be seen until they are (#1939). Stop
    // once the loop is back in IDLE.
    wait_for(HANG_GUARD, || idles() > idles_before_stop);

    // Stop ends IDLE and logs out (the commands below), not by waiting:
    // the thread ended within the stop's limit, so its entry is gone.
    let started = std::time::Instant::now();
    engine.stop_live_updates(account.0);
    let elapsed = started.elapsed();
    assert_eq!(
        engine.live_finished(account.0),
        None,
        "stop ran over its limit (took {elapsed:?})"
    );
    assert!(elapsed < engine.stop_limit(), "{elapsed:?}");
    let commands = runtime.block_on(imap.received_commands());
    assert!(
        commands.ends_with(&["DONE".to_string(), "LOGOUT".to_string()]),
        "{commands:?}"
    );
    // Stopping again, or an account that is not running, does nothing.
    engine.stop_live_updates(account.0);
    engine.stop_live_updates(9999);

    // Start after stop opens a new connection, which idles too.
    let idles_before = idles();
    assert_eq!(engine.start_live_updates(account.0), Ok(()));
    wait_for(HANG_GUARD, || idles() > idles_before);
    assert_eq!(imap.connections_accepted(), 2);
    engine.stop_live_updates(account.0);

    assert_eq!(
        engine.start_live_updates(9999),
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::NotFound
        })
    );
    drop(engine);
    drop(store);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_stop_that_runs_over_its_limit_keeps_a_new_start_from_opening_a_second_connection() {
    let path = std::env::temp_dir().join(format!(
        "mailcrane-ffi-live-slow-stop-{}.db",
        std::process::id()
    ));
    let mut engine = SyncEngine::new(
        path.to_string_lossy().into_owned(),
        Arc::new(Collect::default()),
    );
    Arc::get_mut(&mut engine)
        .expect("only reference")
        .live_config
        .stop_within = Duration::from_millis(100);

    // A live thread stuck closing its connection: it ignores the stop
    // until released.
    let (release, released) = mpsc::channel::<()>();
    let (done_tx, done) = mpsc::channel();
    let (stop, _signal) = live_stop();
    let thread = std::thread::spawn(move || {
        let _ = released.recv();
        let _ = done_tx.send(());
    });
    engine.live.lock().expect("lock").insert(
        7,
        LiveThread {
            stop,
            done,
            thread,
            stopping: false,
        },
    );

    // The stop gives up waiting, but the thread is remembered as stopping.
    engine.stop_live_updates(7);
    assert!(engine
        .live
        .lock()
        .expect("lock")
        .get(&7)
        .is_some_and(|t| t.stopping));

    // A start while it is still stuck fails instead of starting beside it.
    assert!(engine.start_live_updates(7).is_err());
    assert!(engine
        .live
        .lock()
        .expect("lock")
        .get(&7)
        .is_some_and(|t| t.stopping));

    // Once it finishes, a stop clears it.
    release.send(()).expect("release");
    engine.stop_live_updates(7);
    assert!(engine.live.lock().expect("lock").get(&7).is_none());
    let _ = std::fs::remove_file(&path);
}

/// What the background checks do: sync, then take (#1350).
fn sync_and_take(engine: &SyncEngine) -> Result<Vec<NewMailNotification>, SyncFailure> {
    engine.background_sync(60)?;
    engine.take_new_mail()
}

#[test]
fn new_mail_is_notified_until_acknowledged_through_background_sync() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let raws = vec![b"Subject: Already here\r\nFrom: Bob <bob@example.net>\r\nMessage-ID: <old@example.net>\r\n\r\nHi\r\n".to_vec()];
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws)
            .start()
            .await
            .expect("fake imap")
    });
    let path = std::env::temp_dir().join(format!("mailcrane-ffi-notify-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Me".into(),
            // Mail from the account's own address is never notified, so the
            // account isn't any of the senders below.
            email: "me@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: imap.addr().port(),
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    drop(store);
    let platform = Arc::new(Platform::default());
    platform
        .put(
            SecretKey::account_password(account.0).as_str().to_owned(),
            b"pw".to_vec(),
        )
        .expect("password");
    let _lease = install_for_test(platform);
    let engine = SyncEngine::new(
        path.to_string_lossy().into_owned(),
        Arc::new(Collect::default()),
    );
    *engine.extra_root_cert.lock().expect("lock") = Some(imap.root_cert_der().to_vec());

    // Before any sync there is nothing to look at.
    assert_eq!(engine.take_new_mail(), Ok(vec![]));
    // The first background sync finds the folders, syncs the inbox and only
    // records what is already there.
    assert_eq!(sync_and_take(&engine), Ok(vec![]));

    // A message arrives: notified once, with what a notification shows.
    let arrived = "Subject: Lunch?\r\nFrom: Carol <carol@example.net>\r\nMessage-ID: <new@example.net>\r\n\r\nNoon?\r\n";
    runtime.block_on(imap.mailbox().deliver("INBOX", arrived.as_bytes().to_vec()));
    let got = sync_and_take(&engine).expect("sync");
    assert_eq!(got.len(), 1, "{got:?}");
    // The sender comes from the message's own From (#416).
    assert_eq!(got[0].sender, "Carol");
    assert_eq!(got[0].subject, "Lunch?");
    assert_eq!(got[0].account_id, account.0);
    assert_eq!(got[0].account_email, "me@example.org");

    // Not acknowledged (the app died before posting it): the next sync
    // returns it again, as does a plain take (#1350).
    assert_eq!(sync_and_take(&engine).as_ref(), Ok(&got));
    assert_eq!(engine.take_new_mail().as_ref(), Ok(&got));
    // Acknowledged: never again, even after another sync. Unknown mail is
    // ignored.
    let mut unknown = got[0].clone();
    unknown.key = "<unknown@example.net>".into();
    assert_eq!(engine.ack_new_mail(vec![got[0].clone(), unknown]), Ok(()));
    assert_eq!(sync_and_take(&engine), Ok(vec![]));
    assert_eq!(engine.take_new_mail(), Ok(vec![]));

    // #315: a bidi override in the subject ("Pay <RLO>fdp.exe<PDF> now")
    // never reaches the notification, so it can't reverse what it shows.
    let disguised = "Subject: =?utf-8?B?UGF5IOKArmZkcC5leGXigKwgbm93?=\r\nFrom: Carol <carol@example.net>\r\nMessage-ID: <bidi@example.net>\r\n\r\nPay\r\n";
    runtime.block_on(
        imap.mailbox()
            .deliver("INBOX", disguised.as_bytes().to_vec()),
    );
    let got = sync_and_take(&engine).expect("sync");
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].subject, "Pay fdp.exe now");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_jmap_account_syncs_through_the_same_calls() {
    use mailcrane_testkit::{FakeEmail, FakeJmap};
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .email(FakeEmail {
                id: "m1".into(),
                mailbox_id: "mb-inbox".into(),
                received_at: "2026-11-25T08:00:00Z".into(),
                subject: "Hello over JMAP".into(),
                from: "bob@example.net".into(),
                seen: false,
                raw: "From: bob@example.net\r\nSubject: Hello over JMAP\r\n\r\nJMAP body\r\n"
                    .into(),
            })
            .start()
            .await
            .expect("fake jmap")
    });
    let path = std::env::temp_dir().join(format!("mailcrane-ffi-jmap-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Ana".into(),
                email: "ana@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "ana@example.org".into(),
            },
            &server.base_url(),
        )
        .expect("account");
    drop(store);
    let platform = Arc::new(Platform::default());
    platform
        .put(
            SecretKey::account_password(account.0).as_str().to_owned(),
            b"pw".to_vec(),
        )
        .expect("password");
    let _lease = install_for_test(platform);
    let engine = SyncEngine::new(
        path.to_string_lossy().into_owned(),
        Arc::new(Collect::default()),
    );
    *engine.extra_root_cert.lock().expect("lock") = Some(server.root_cert_der().to_vec());

    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    // #462 review: JMAP work runs on the engine's own thread too.
    let synced = super::stack_tests::on_small_stack(|| engine.sync_folder(inbox));
    assert_eq!(synced, Ok(1));
    let store = Store::open(&path).expect("store");
    let message = store
        .list_messages(FolderId(inbox), 10, 0)
        .expect("list")
        .pop()
        .expect("the message");
    assert_eq!(message.details.subject, "Hello over JMAP");
    drop(store);
    // #472: opening doesn't wait for the account's sync. Another thread
    // holds the account's writer lock, as a slow sync does, while the
    // message is opened; the open finishes first.
    let gate = engine.account_lock(account);
    let (held_tx, held_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let fetched = std::thread::scope(|scope| {
        scope.spawn(move || {
            let _guard = gate.lock();
            let _ = held_tx.send(());
            let _ = release_rx.recv();
        });
        held_rx.recv().expect("the writer lock is held");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let (engine, id) = (&engine, message.id.0);
        scope.spawn(move || {
            let _ = done_tx.send(super::stack_tests::on_small_stack(|| engine.fetch_body(id)));
        });
        let fetched = done_rx.recv_timeout(std::time::Duration::from_secs(20));
        // Let the "sync" finish either way, so a waiting open can end.
        let _ = release_tx.send(());
        fetched
    });
    assert_eq!(fetched, Ok(Ok(())), "opened while the sync held the lock");
    let store = Store::open(&path).expect("store");
    let body = store.get_body(message.id).expect("read").expect("stored");
    assert!(String::from_utf8_lossy(&body).contains("JMAP body"));
    // Live updates are a no-op for JMAP (push comes later), not an error.
    assert_eq!(engine.start_live_updates(account.0), Ok(()));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_local_only_account_never_connects() {
    // A live fake server, and a local-only account (#289) aimed at it with a
    // valid password: every call must still leave the server untouched.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("fixtures@example.org", "pw")
            .folder("INBOX", vec![b"Subject: x\r\n\r\ny\r\n".to_vec()])
            .start()
            .await
            .expect("fake imap")
    });

    let path = std::env::temp_dir().join(format!("mailcrane-ffi-local-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_local_account(&NewAccount {
            display_name: "Fixtures".into(),
            email: "fixtures@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: imap.addr().port(),
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "fixtures@example.org".into(),
        })
        .expect("account");
    let folder = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "Inbox".into(),
            delimiter: Some("/".into()),
            role: None,
            uidvalidity: Some(1),
            uidnext: Some(2),
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    let message = store
        .upsert_message_header(&mailcrane_store::NewMessageHeader {
            folder_id: folder,
            uid: 1,
            message_id_header: None,
            in_reply_to: None,
            references_json: "[]".into(),
            thread_id: None,
            subject: "x".into(),
            from_name: None,
            from_addr: Some("ann@example.org".into()),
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
    drop(store);

    let platform = Arc::new(Platform::default());
    platform
        .put(
            SecretKey::account_password(account.0).as_str().to_owned(),
            b"pw".to_vec(),
        )
        .expect("password");
    let _lease = install_for_test(platform);

    let collect = Arc::new(Collect::default());
    let engine = SyncEngine::new(path.to_string_lossy().into_owned(), collect.clone());
    *engine.extra_root_cert.lock().expect("lock") = Some(imap.root_cert_der().to_vec());

    assert_eq!(engine.sync_folder(folder.0), Ok(0));
    assert_eq!(engine.load_older(folder.0, 50), Ok(0));
    assert_eq!(engine.refresh_folders(account.0), Ok(Some(folder.0)));
    assert_eq!(engine.fetch_body(message.0), Ok(()));
    assert_eq!(engine.start_live_updates(account.0), Ok(()));
    // Actions apply locally and are confirmed instead of replayed.
    assert_eq!(engine.mark_read(message.0), Ok(()));
    assert_eq!(engine.replay_actions(account.0), Ok(0));
    assert!(engine.take_new_mail().expect("notifications").is_empty());
    assert_eq!(engine.background_sync(5), Ok(()));
    std::thread::sleep(std::time::Duration::from_millis(300));
    engine.stop_live_updates(account.0);

    let store = Store::open(&path).expect("store");
    assert_eq!(store.count_pending_ops(account).expect("ops"), 0);
    let header = store
        .get_message_header(message)
        .expect("header")
        .expect("exists");
    assert!(header.details.flags.seen);
    // The backstop itself, for any path that reaches the login.
    assert!(matches!(
        imap_login(&store, account, None),
        Err(events::SyncErrorKind::NotFound)
    ));
    // No error events either: a local account is quiet.
    let errors = collect
        .0
        .lock()
        .expect("events")
        .iter()
        .filter(|e| matches!(e, CoreEvent::SyncError { .. }))
        .count();
    assert_eq!(errors, 0);
    assert_eq!(imap.connections_accepted(), 0, "the server was contacted");
    drop(store);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn an_unreadable_local_marker_fails_loudly_and_never_connects() {
    // An ordinary account aimed at a live server, whose local-only marker
    // can't be read (the column is gone): calls must report a storage
    // failure instead of quietly succeeding, and still never connect.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("bob@example.org", "pw")
            .folder("INBOX", vec![b"Subject: x\r\n\r\ny\r\n".to_vec()])
            .start()
            .await
            .expect("fake imap")
    });

    let path = std::env::temp_dir().join(format!("mailcrane-ffi-marker-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Bob".into(),
            email: "bob@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: imap.addr().port(),
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "bob@example.org".into(),
        })
        .expect("account");
    let folder = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "Inbox".into(),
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
    drop(store);
    let conn = rusqlite::Connection::open(&path).expect("raw");
    conn.execute_batch("ALTER TABLE accounts RENAME COLUMN local_only TO gone")
        .expect("rename");
    drop(conn);

    let platform = Arc::new(Platform::default());
    platform
        .put(
            SecretKey::account_password(account.0).as_str().to_owned(),
            b"pw".to_vec(),
        )
        .expect("password");
    let _lease = install_for_test(platform);
    let collect = Arc::new(Collect::default());
    let engine = SyncEngine::new(path.to_string_lossy().into_owned(), collect.clone());
    *engine.extra_root_cert.lock().expect("lock") = Some(imap.root_cert_der().to_vec());

    fn storage<T>() -> Result<T, SyncFailure> {
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::Storage,
        })
    }
    assert_eq!(engine.sync_folder(folder.0), storage());
    assert_eq!(engine.load_older(folder.0, 10), storage());
    assert_eq!(engine.refresh_folders(account.0), storage());
    assert_eq!(engine.start_live_updates(account.0), storage());
    assert_eq!(engine.replay_actions(account.0), storage());
    let storage_errors = || {
        collect
            .0
            .lock()
            .expect("events")
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    CoreEvent::SyncError {
                        kind: SyncErrorKind::Storage,
                        ..
                    }
                )
            })
            .count()
    };
    let before = storage_errors();
    assert!(engine.take_new_mail().is_err());
    // The account's failure goes to the listener too, so it isn't lost when
    // another account's take succeeds (#1350).
    assert_eq!(storage_errors(), before + 1);
    // Background sync skips the account without connecting and reports it.
    assert_eq!(engine.background_sync(5), Ok(()));
    let reported = collect.0.lock().expect("events").iter().any(|e| {
        matches!(
            e,
            CoreEvent::SyncError {
                kind: SyncErrorKind::Storage,
                ..
            }
        )
    });
    assert!(reported, "the failure is reported");
    let store = Store::open(&path).expect("store");
    assert!(matches!(
        imap_login(&store, account, None),
        Err(events::SyncErrorKind::Storage)
    ));
    assert_eq!(imap.connections_accepted(), 0, "the server was contacted");
    drop(store);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn the_servers_namespace_is_used_for_top_level_folders() {
    // #325: the server says INBOX. is the personal namespace. A folder
    // outside it ("Shared") means the folder list alone wouldn't suggest
    // it, so INBOX.Receipts can only come from NAMESPACE.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("ns@example.org", "pw")
            .namespace("INBOX.", '.')
            .folder("INBOX", Vec::new())
            .folder("INBOX.Projects", Vec::new())
            .folder("Shared", Vec::new())
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("ns.db");
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Ns".into(),
            email: "ns@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: imap.addr().port(),
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "ns@example.org".into(),
        })
        .expect("account");
    drop(store);
    let platform = Arc::new(Platform::default());
    platform
        .put(
            SecretKey::account_password(account.0).as_str().to_owned(),
            b"pw".to_vec(),
        )
        .expect("password");
    let _lease = install_for_test(platform);
    let engine = SyncEngine::new(
        path.to_string_lossy().into_owned(),
        Arc::new(Collect::default()),
    );
    *engine.extra_root_cert.lock().expect("lock") = Some(imap.root_cert_der().to_vec());
    engine.refresh_folders(account.0).expect("refresh");

    let id = engine
        .create_folder(account.0, None, "Receipts".into())
        .expect("create");
    let store = Store::open(&path).expect("store");
    let remote = |id: i64| {
        store
            .get_folder(FolderId(id))
            .expect("get")
            .expect("folder")
            .details
            .remote_name
    };
    assert_eq!(remote(id), "INBOX.Receipts");
    // "Shared" moved to the top lands in the namespace too.
    let shared = store
        .list_folders(account)
        .expect("list")
        .into_iter()
        .find(|f| f.details.remote_name == "Shared")
        .expect("shared")
        .id;
    engine.move_folder(shared.0, None).expect("move");
    assert_eq!(remote(shared.0), "INBOX.Shared");
    let mut names = runtime.block_on(imap.mailbox().folder_names());
    names.sort();
    assert_eq!(
        names,
        ["INBOX", "INBOX.Projects", "INBOX.Receipts", "INBOX.Shared"]
    );
}

#[test]
fn a_jmap_account_manages_folders_through_mailbox_set() {
    // M4-26: create, rename, move and delete on a JMAP account, each made
    // on the server first, with the same rules as IMAP.
    use crate::folders::{can_manage_folders, list_folders};
    use crate::sync::folder_admin::{FolderFailure, FolderNameProblem};
    use mailcrane_testkit::{FakeEmail, FakeJmap};
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("jo@example.org", "pw")
            .mailbox("mb-inbox", "Inbox", Some("inbox"), None)
            .mailbox("mb-trash", "Trash", Some("trash"), None)
            .mailbox("mb-projects", "Projects", None, None)
            .mailbox("mb-mail", "Mail", None, None)
            .email(FakeEmail {
                id: "m1".into(),
                mailbox_id: "mb-mail".into(),
                received_at: "2026-11-25T08:00:00Z".into(),
                subject: "Kept".into(),
                from: "bob@example.net".into(),
                seen: true,
                raw: "From: bob@example.net\r\nSubject: Kept\r\n\r\nHi\r\n".into(),
            })
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("jmap-folders.db");
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_jmap_account(
            &NewAccount {
                display_name: "Jo".into(),
                email: "jo@example.org".into(),
                imap_host: String::new(),
                imap_port: 0,
                imap_security: Security::Tls,
                smtp_host: String::new(),
                smtp_port: 0,
                smtp_security: Security::Tls,
                username: "jo@example.org".into(),
            },
            &server.base_url(),
        )
        .expect("account");
    drop(store);
    let platform = Arc::new(Platform::default());
    platform
        .put(
            SecretKey::account_password(account.0).as_str().to_owned(),
            b"pw".to_vec(),
        )
        .expect("password");
    let _lease = install_for_test(platform);
    let db = path.to_string_lossy().into_owned();
    let engine = SyncEngine::new(db.clone(), Arc::new(Collect::default()));
    *engine.extra_root_cert.lock().expect("lock") = Some(server.root_cert_der().to_vec());
    engine.refresh_folders(account.0).expect("folders");

    assert_eq!(can_manage_folders(db.clone(), account.0), Ok(true));
    let id_of = |remote: &str| {
        Store::open(&path)
            .expect("store")
            .list_folders(account)
            .expect("list")
            .into_iter()
            .find(|f| f.details.remote_name == remote)
            .map(|f| f.id.0)
    };
    let changeable = |remote: &str| {
        let id = id_of(remote).expect("folder");
        list_folders(db.clone(), account.0)
            .expect("list")
            .into_iter()
            .find(|f| f.id == id)
            .map(|f| f.can_change)
    };
    assert_eq!(changeable("Inbox"), Some(false));
    assert_eq!(changeable("Projects"), Some(true));
    let server_parent = |name: &str| {
        server
            .mailboxes()
            .into_iter()
            .find(|m| m.name == name)
            .map(|m| m.parent_id)
    };

    // Create at the top and under a folder.
    let receipts = engine
        .create_folder(account.0, None, "Receipts".into())
        .expect("create");
    assert_eq!(server_parent("Receipts"), Some(None));
    let projects = id_of("Projects").expect("projects");
    engine
        .create_folder(account.0, Some(projects), "2026".into())
        .expect("create");
    assert_eq!(server_parent("2026"), Some(Some("mb-projects".into())));
    assert!(id_of("Projects/2026").is_some());

    // Rename: the subfolder's path follows; the server keeps the parent.
    engine
        .rename_folder(projects, "Work".into())
        .expect("rename");
    assert!(server_parent("Work").is_some() && server_parent("Projects").is_none());
    assert_eq!(id_of("Work"), Some(projects));
    assert!(id_of("Work/2026").is_some());

    // Move under Work.
    engine.move_folder(receipts, Some(projects)).expect("move");
    assert_eq!(server_parent("Receipts"), Some(Some("mb-projects".into())));
    assert_eq!(id_of("Work/Receipts"), Some(receipts));

    // Refused before contacting the server.
    assert_eq!(
        engine.create_folder(account.0, None, "a/b".into()),
        Err(FolderFailure::InvalidName {
            problem: FolderNameProblem::Separator {
                separator: "/".into()
            }
        })
    );
    let inbox = id_of("Inbox").expect("inbox");
    assert_eq!(
        engine.rename_folder(inbox, "Post".into()),
        Err(FolderFailure::SystemFolder)
    );
    assert_eq!(
        engine.delete_folder(projects),
        Err(FolderFailure::HasSubfolders)
    );

    // The server refuses a folder that still holds mail: nothing changes here.
    let mail = id_of("Mail").expect("mail");
    let before = Store::open(&path)
        .expect("store")
        .list_folders(account)
        .expect("list");
    assert_eq!(engine.delete_folder(mail), Err(FolderFailure::HasMessages));
    assert_eq!(
        Store::open(&path)
            .expect("store")
            .list_folders(account)
            .expect("list"),
        before
    );
    assert!(server_parent("Mail").is_some());

    // An empty folder goes, on the server and here.
    let year = id_of("Work/2026").expect("2026");
    engine.delete_folder(year).expect("delete");
    assert!(server_parent("2026").is_none());
    assert!(id_of("Work/2026").is_none());
}

#[test]
fn opening_on_one_account_while_another_account_syncs_works() {
    // #472 / #483: the writer lock is per account, so an open on account A
    // races account B's sync writing to the same database file. Its save is
    // marked urgent and the store waits for SQLite's write lock, so the open
    // succeeds rather than failing with SQLITE_BUSY.
    use mailcrane_testkit::{FakeEmail, FakeJmap};
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .email(FakeEmail {
                id: "m1".into(),
                mailbox_id: "mb-inbox".into(),
                received_at: "2026-11-25T08:00:00Z".into(),
                subject: "Busy day".into(),
                from: "bob@example.net".into(),
                seen: false,
                raw: "From: bob@example.net\r\nSubject: Busy day\r\n\r\nStill opens\r\n".into(),
            })
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("two-accounts.db");
    let store = Store::open(&path).expect("store");
    let new_account = |email: &str| NewAccount {
        display_name: email.into(),
        email: email.into(),
        imap_host: String::new(),
        imap_port: 0,
        imap_security: Security::Tls,
        smtp_host: String::new(),
        smtp_port: 0,
        smtp_security: Security::Tls,
        username: email.into(),
    };
    let a = store
        .insert_jmap_account(&new_account("ana@example.org"), &server.base_url())
        .expect("account a");
    drop(store);
    let platform = Arc::new(Platform::default());
    platform
        .put(
            SecretKey::account_password(a.0).as_str().to_owned(),
            b"pw".to_vec(),
        )
        .expect("password");
    let _lease = install_for_test(platform);
    let engine = SyncEngine::new(
        path.to_string_lossy().into_owned(),
        Arc::new(Collect::default()),
    );
    *engine.extra_root_cert.lock().expect("lock") = Some(server.root_cert_der().to_vec());
    let inbox = engine
        .refresh_folders(a.0)
        .expect("folders")
        .expect("an inbox");
    assert_eq!(engine.sync_folder(inbox), Ok(1));
    let message = Store::open(&path)
        .expect("store")
        .list_messages(FolderId(inbox), 10, 0)
        .expect("list")
        .pop()
        .expect("the message");

    // Account B "syncs" (#505): it holds SQLite's write lock the whole
    // time, as one long sync transaction would, and lets go only while
    // another thread writes urgently, which is what the store's own write
    // transactions do (`yield_to_urgent`). So the open succeeds only if its
    // save is marked urgent. Without the mark, B never lets go and the save
    // times out with SQLITE_BUSY, on every OS and every disk: no luck with
    // gaps between B's transactions, as the free-running batches had.
    let stop = std::sync::atomic::AtomicBool::new(false);
    let key = path.to_string_lossy().into_owned();
    let fetched = std::thread::scope(|scope| {
        scope.spawn(|| {
            let conn = rusqlite::Connection::open(&path).expect("b's connection");
            let running = || !stop.load(std::sync::atomic::Ordering::SeqCst);
            let pause = || std::thread::sleep(std::time::Duration::from_millis(2));
            while running() {
                conn.execute_batch("BEGIN IMMEDIATE")
                    .expect("b takes the write lock");
                while running() && !mailcrane_store::urgent_writers_waiting(&key) {
                    pause();
                }
                conn.execute_batch("COMMIT").expect("b lets go");
                while running() && mailcrane_store::urgent_writers_waiting(&key) {
                    pause();
                }
            }
        });
        // Stops B however the open ends, a panic included, so the scope
        // can't wait for B forever.
        struct Stop<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let _stop = Stop(&stop);
        engine.fetch_body(message.id.0)
    });
    assert_eq!(fetched, Ok(()), "opened beside another account's sync");
    let body = Store::open(&path)
        .expect("store")
        .get_body(message.id)
        .expect("read")
        .expect("stored");
    assert!(String::from_utf8_lossy(&body).contains("Still opens"));
}

#[test]
fn new_mail_never_takes_the_id_of_a_message_moved_away_in_the_same_refresh() {
    // #631: the newest message is moved away on another device and new mail
    // arrives; one refresh removes the first and stores the second. An id the
    // app still holds (the open message) must not reach the new mail.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let raws: Vec<Vec<u8>> = (1..=3)
        .map(|n| {
            format!("Subject: Message {n}\r\nMessage-ID: <m{n}@example.org>\r\n\r\nBody {n}\r\n")
                .into_bytes()
        })
        .collect();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws)
            .folder("Archive", Vec::new())
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("m.db");
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: imap.addr().port(),
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "alice@example.org".into(),
        })
        .expect("account");
    drop(store);
    let platform = Arc::new(Platform::default());
    platform
        .put(
            SecretKey::account_password(account.0).as_str().to_owned(),
            b"pw".to_vec(),
        )
        .expect("password");
    let _lease = install_for_test(platform);
    let collect = Arc::new(Collect::default());
    let engine = SyncEngine::new(path.to_string_lossy().into_owned(), collect.clone());
    *engine.extra_root_cert.lock().expect("lock") = Some(imap.root_cert_der().to_vec());
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    assert_eq!(engine.sync_folder(inbox), Ok(3));
    let store = Store::open(&path).expect("store");
    let newest = store
        .list_messages(FolderId(inbox), 1, 0)
        .expect("page")
        .pop()
        .expect("a message");
    drop(store);

    // Elsewhere: the newest goes to Archive, and new mail arrives.
    runtime.block_on(async {
        imap.mailbox()
            .move_messages("INBOX", |uid| uid == newest.details.uid, "Archive")
            .await;
        imap.mailbox()
            .deliver(
                "INBOX",
                b"Subject: New mail\r\nMessage-ID: <new@example.org>\r\n\r\nNew\r\n".to_vec(),
            )
            .await;
    });
    engine.sync_folder(inbox).expect("refresh");

    let store = Store::open(&path).expect("store");
    let arrived = store
        .list_messages(FolderId(inbox), 10, 0)
        .expect("page")
        .into_iter()
        .find(|m| m.details.subject == "New mail")
        .expect("the new mail is stored");
    assert_ne!(
        arrived.id, newest.id,
        "the new mail took the moved message's id"
    );
    assert!(store.get_message_header(newest.id).expect("get").is_none());
    drop(store);
    // The open message's id now names nothing: the new mail isn't fetched.
    assert_eq!(
        engine.fetch_body(newest.id.0),
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::MessageGone
        })
    );
    let store = Store::open(&path).expect("store");
    assert!(store.get_body(arrived.id).expect("body").is_none());
}

/// #986: `fetch_body_following` end to end against the fake IMAP server.
mod following {
    use super::*;
    use mailcrane_store::{FolderRole, MessageId};
    use mailcrane_testkit::fault::Fault;

    const RAW: &str = "Message-ID: <moved@example.org>\r\nFrom: Bob <bob@example.org>\r\n\
        Date: Mon, 1 Jan 2024 10:00:00 +0000\r\nSubject: Moved\r\n\r\nThe body\r\n";

    struct Setup {
        runtime: tokio::runtime::Runtime,
        imap: FakeImap,
        engine: Arc<SyncEngine>,
        path: std::path::PathBuf,
        work: FolderId,
        archive: FolderId,
        other: FolderId,
        trash: FolderId,
        // Last, so it drops after the engine has closed the database (#1030 review: Windows can't remove an
        // open file).
        _db: TempDb,
        // After the engine too, so the store stays this test's until it is gone (#1927).
        _lease: crate::secrets::SecretStoreLease,
    }

    /// Removes the test database and its journal files when dropped.
    struct TempDb(std::path::PathBuf);

    impl Drop for TempDb {
        fn drop(&mut self) {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
            }
        }
    }

    impl Setup {
        /// Work holds the message; Archive is empty. Work is synced, headers only: it isn't the
        /// inbox, so nothing prefetches its bodies.
        fn new(name: &str, faults: Vec<Fault>) -> Self {
            Self::with(name, faults, Vec::new(), None)
        }

        /// [`Setup::new`] with messages already in Archive (on the server only) and a first-sync size.
        fn with(
            name: &str,
            faults: Vec<Fault>,
            archive: Vec<Vec<u8>>,
            initial_count: Option<usize>,
        ) -> Self {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .expect("runtime");
            let imap = runtime.block_on(async {
                let mut b = FakeImap::builder()
                    .user("alice@example.org", "pw")
                    .folder("INBOX", vec![])
                    .folder("Work", vec![RAW.as_bytes().to_vec()])
                    .folder("Archive", archive)
                    .folder("Other", vec![])
                    .folder("Trash", vec![]);
                for f in faults {
                    b = b.fault(f);
                }
                b.start().await.expect("fake imap")
            });
            let path = std::env::temp_dir().join(format!(
                "mailcrane-ffi-follow-{name}-{}.db",
                std::process::id()
            ));
            let _ = std::fs::remove_file(&path);
            let store = Store::open(&path).expect("store");
            let account = store
                .insert_account(&NewAccount {
                    display_name: "Alice".into(),
                    email: "alice@example.org".into(),
                    imap_host: "localhost".into(),
                    imap_port: imap.addr().port(),
                    imap_security: Security::Tls,
                    smtp_host: "localhost".into(),
                    smtp_port: 587,
                    smtp_security: Security::Starttls,
                    username: "alice@example.org".into(),
                })
                .expect("account");
            let folder = |name: &str, role: Option<FolderRole>| NewFolder {
                account_id: account,
                remote_name: name.into(),
                display_name: name.into(),
                delimiter: Some("/".into()),
                role,
                uidvalidity: None,
                uidnext: None,
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            };
            let work = store.upsert_folder(&folder("Work", None)).expect("work");
            let archive = store
                .upsert_folder(&folder("Archive", Some(FolderRole::Archive)))
                .expect("archive");
            let other = store.upsert_folder(&folder("Other", None)).expect("other");
            let trash = store
                .upsert_folder(&folder("Trash", Some(FolderRole::Trash)))
                .expect("trash");
            drop(store);
            let platform = Arc::new(Platform::default());
            platform
                .put(
                    SecretKey::account_password(account.0).as_str().to_owned(),
                    b"pw".to_vec(),
                )
                .expect("password");
            let lease = install_for_test(platform);
            let collect = Arc::new(Collect::default());
            let mut engine = SyncEngine::new(path.to_string_lossy().into_owned(), collect.clone());
            if let Some(n) = initial_count {
                if let Some(e) = Arc::get_mut(&mut engine) {
                    e.config.initial_count = n;
                }
            }
            *engine.extra_root_cert.lock().expect("lock") = Some(imap.root_cert_der().to_vec());
            assert_eq!(engine.sync_folder(work.0), Ok(1));
            Self {
                runtime,
                imap,
                engine,
                path: path.clone(),
                work,
                archive,
                other,
                trash,
                _db: TempDb(path),
                _lease: lease,
            }
        }

        fn only(&self, folder: FolderId) -> MessageId {
            let store = Store::open(&self.path).expect("store");
            let mut page = store.list_messages(folder, 10, 0).expect("page");
            assert_eq!(page.len(), 1, "one message in {folder:?}");
            page.pop().expect("a message").id
        }

        fn stored(&self, id: MessageId) -> bool {
            let store = Store::open(&self.path).expect("store");
            store.get_message_header(id).expect("read").is_some()
        }

        fn has_body(&self, id: MessageId) -> bool {
            let store = Store::open(&self.path).expect("store");
            store.get_body(id).expect("body").is_some()
        }

        /// Moves the message from Work to Archive on the server, and syncs Archive.
        fn move_to_archive(&self) {
            let mailbox = self.imap.mailbox();
            self.runtime
                .block_on(mailbox.move_messages("Work", |_| true, "Archive"));
            assert_eq!(self.engine.sync_folder(self.archive.0), Ok(1));
        }

        fn expunge(&self, folder: &str) {
            let mailbox = self.imap.mailbox();
            self.runtime.block_on(mailbox.expunge(folder, 1));
        }

        fn commands(&self) -> Vec<String> {
            self.runtime.block_on(self.imap.received_commands())
        }

        /// Moves every message in `from` to `to` on the server.
        fn move_on_server(&self, from: &str, to: &str) {
            let mailbox = self.imap.mailbox();
            self.runtime
                .block_on(mailbox.move_messages(from, |_| true, to));
        }

        /// Expunges UID `uid` from `folder` on the server.
        fn expunge_uid(&self, folder: &str, uid: u32) {
            let mailbox = self.imap.mailbox();
            self.runtime.block_on(mailbox.expunge(folder, uid));
        }

        /// Delivers `raw` to `folder` on the server.
        fn deliver(&self, folder: &str, raw: Vec<u8>) {
            let mailbox = self.imap.mailbox();
            self.runtime.block_on(mailbox.deliver(folder, raw));
        }

        /// The UIDs stored for `folder`, ascending.
        fn uids(&self, folder: FolderId) -> Vec<u32> {
            let store = Store::open(&self.path).expect("store");
            let mut uids = store.list_uids(folder).expect("uids");
            uids.sort_unstable();
            uids
        }

        /// The stored row for UID `uid` in `folder`.
        fn row_for_uid(&self, folder: FolderId, uid: u32) -> MessageId {
            let store = Store::open(&self.path).expect("store");
            store
                .list_messages(folder, 100, 0)
                .expect("page")
                .into_iter()
                .find(|m| m.details.uid == uid)
                .expect("stored")
                .id
        }
    }

    /// The answer when the opened message and every copy are gone, naming the folders to refresh.
    fn gone(id: MessageId, stale: &[FolderId]) -> Result<FollowedBody, SyncFailure> {
        Ok(FollowedBody {
            message_id: id.0,
            failure: Some(SyncErrorKind::MessageGone),
            stale_folders: stale.iter().map(|f| f.0).collect(),
            moved_to: None,
        })
    }

    #[test]
    fn the_message_itself_opens_with_no_lookup() {
        let s = Setup::new("itself", vec![]);
        let id = s.only(s.work);
        assert_eq!(
            s.engine.fetch_body_following(id.0),
            Ok(FollowedBody {
                message_id: id.0,
                failure: None,
                stale_folders: vec![],
                moved_to: None,
            })
        );
        assert!(s.has_body(id));
    }

    #[test]
    fn a_moved_message_opens_its_copy_without_a_sync() {
        let s = Setup::new("moved", vec![]);
        let original = s.only(s.work);
        s.move_to_archive();
        let copy = s.only(s.archive);
        let before = s.commands().len();
        assert_eq!(
            s.engine.fetch_body_following(original.0),
            Ok(FollowedBody {
                message_id: copy.0,
                failure: None,
                stale_folders: vec![s.work.0],
                moved_to: None,
            })
        );
        assert!(s.has_body(copy));
        assert!(
            s.stored(original),
            "nothing local changes; its folder's next sync removes it"
        );
        // Two body fetches (the original's, then the copy's), and nothing a folder sync sends.
        let sent = s.commands().split_off(before);
        let fetches = sent.iter().filter(|c| c.as_str() == "UID FETCH").count();
        assert_eq!(fetches, 2, "{sent:?}");
        assert!(
            !sent.iter().any(|c| c == "UID SEARCH" || c == "STATUS"),
            "{sent:?}"
        );
    }

    #[test]
    fn following_from_a_copy_skips_the_stale_original() {
        // #1030 review: the app holds the copy's id (its download failed). The copy then moves on; following from
        // it, the stale original (still stored, ranked first) is gone too, and the follow tries the next copy.
        let s = Setup::new("from-copy", vec![]);
        let original = s.only(s.work);
        s.move_to_archive();
        let copy = s.only(s.archive);
        let mailbox = s.imap.mailbox();
        s.runtime
            .block_on(mailbox.move_messages("Archive", |_| true, "Other"));
        assert_eq!(s.engine.sync_folder(s.other.0), Ok(1));
        let moved_on = s.only(s.other);
        assert!(
            s.stored(original) && s.stored(copy),
            "Work and Archive haven't synced"
        );
        assert_eq!(
            s.engine.fetch_body_following(copy.0),
            Ok(FollowedBody {
                message_id: moved_on.0,
                failure: None,
                stale_folders: vec![s.archive.0, s.work.0],
                moved_to: None,
            })
        );
        assert!(s.has_body(moved_on));
    }

    #[test]
    fn a_copy_gone_too_is_gone() {
        let s = Setup::new("gone-too", vec![]);
        let original = s.only(s.work);
        s.move_to_archive();
        let copy = s.only(s.archive);
        s.expunge("Archive");
        assert_eq!(
            s.engine.fetch_body_following(original.0),
            gone(original, &[s.work, s.archive])
        );
        assert!(s.stored(original));
        assert!(
            s.stored(copy),
            "the copy's own folder sync decides about it"
        );
    }

    #[test]
    fn with_no_copy_its_gone_and_nothing_changes() {
        let s = Setup::new("no-copy", vec![]);
        let original = s.only(s.work);
        s.expunge("Work");
        assert_eq!(
            s.engine.fetch_body_following(original.0),
            gone(original, &[s.work])
        );
        assert!(
            s.stored(original),
            "a failed open leaves the mailbox unchanged (AGENTS.md section 3)"
        );
    }

    #[test]
    fn a_copy_that_fails_another_way_comes_back_with_its_id() {
        // The copy's body download is refused, as offline or sign-in would fail it: the copy's
        // id comes back with the failure, so Retry loads the copy.
        let s = Setup::new(
            "copy-fails",
            vec![Fault::RefuseCommand {
                folder: Some("Archive".into()),
                text: "UID BODY.PEEK[])".into(),
            }],
        );
        let original = s.only(s.work);
        s.move_to_archive();
        let copy = s.only(s.archive);
        let got = s.engine.fetch_body_following(original.0).expect("followed");
        assert_eq!(got.message_id, copy.0);
        assert_eq!(
            got.stale_folders,
            vec![s.work.0],
            "the gone original's folder"
        );
        assert!(
            got.failure.is_some_and(|k| k != SyncErrorKind::MessageGone),
            "{got:?}"
        );
        assert!(!s.has_body(copy));
        assert!(
            s.stored(original),
            "a failed open leaves the mailbox unchanged"
        );
    }

    fn filler(n: u32) -> Vec<u8> {
        format!(
            "Message-ID: <filler-{n}@example.org>\r\nFrom: Carol <carol@example.org>\r\n\
             Date: Tue, 2 Jan 2024 10:0{n}:00 +0000\r\nSubject: Filler {n}\r\n\r\nx\r\n"
        )
        .into_bytes()
    }

    fn opened(id: MessageId, stale: &[FolderId]) -> Result<FollowedBody, SyncFailure> {
        Ok(FollowedBody {
            message_id: id.0,
            failure: None,
            stale_folders: stale.iter().map(|f| f.0).collect(),
            moved_to: None,
        })
    }

    #[test]
    fn an_unsynced_destination_gets_its_first_sync_and_the_message_opens() {
        // (b): Archive was never synced here; its first sync stores the moved message, which opens.
        let s = Setup::new("server-b", vec![]);
        let original = s.only(s.work);
        s.move_on_server("Work", "Archive");
        let got = s.engine.fetch_body_following(original.0);
        let copy = s.only(s.archive);
        assert_eq!(got, opened(copy, &[s.work]));
        assert!(s.has_body(copy));
        assert!(
            s.stored(original),
            "the open path writes nothing for the original"
        );
    }

    #[test]
    fn a_found_message_comes_in_through_the_folders_sync_with_no_gap_or_duplicate() {
        // Archive is synced; the moved message has a new, higher UID, so Archive's normal sync (through the engine's
        // usual path) brings it in, and a later sync finds nothing missing and nothing twice.
        let s = Setup::with("server-a", vec![], (1..=3).map(filler).collect(), None);
        assert_eq!(s.engine.sync_folder(s.archive.0), Ok(3));
        // New mail arrives after Archive's last sync, then the moved message lands above it (#979 self-review:
        // storing only the found UID would have skipped 4 and 5 for good).
        s.deliver("Archive", filler(4));
        s.deliver("Archive", filler(5));
        let original = s.only(s.work);
        s.move_on_server("Work", "Archive");
        let got = s.engine.fetch_body_following(original.0).expect("followed");
        assert_eq!(got.failure, None);
        assert_eq!(s.uids(s.archive), vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(s.engine.sync_folder(s.archive.0), Ok(0), "nothing new");
        assert_eq!(
            s.uids(s.archive),
            vec![1, 2, 3, 4, 5, 6],
            "no gap, no duplicate"
        );
    }

    #[test]
    fn a_copy_older_than_what_is_loaded_is_named_not_stored() {
        // (c): Archive holds the message at UID 1, but only its newest two are loaded (UIDs 4 and 5). Storing UID 1
        // would make "load older" skip 2 and 3, so the folder is named instead.
        let mut archive = vec![RAW.as_bytes().to_vec()];
        archive.extend((1..=4).map(filler));
        let s = Setup::with("server-c", vec![], archive, Some(2));
        assert_eq!(s.engine.sync_folder(s.archive.0), Ok(2));
        let original = s.only(s.work);
        s.expunge("Work");
        let got = s.engine.fetch_body_following(original.0).expect("followed");
        assert_eq!(got.failure, Some(SyncErrorKind::MessageMoved));
        assert_eq!(got.moved_to, Some(s.archive.0));
        assert_eq!(s.uids(s.archive), vec![4, 5], "nothing stored out of turn");
    }

    #[test]
    fn a_message_moved_to_trash_is_named_never_opened() {
        let s = Setup::new("server-trash", vec![]);
        let original = s.only(s.work);
        s.move_on_server("Work", "Trash");
        let got = s.engine.fetch_body_following(original.0).expect("followed");
        assert_eq!(got.failure, Some(SyncErrorKind::MessageInTrash));
        assert_eq!(got.moved_to, Some(s.trash.0));
        assert!(s.uids(s.trash).is_empty(), "nothing stored from Trash");
    }

    #[test]
    fn a_folder_the_server_refuses_doesnt_stop_the_search() {
        // #1107 review: Archive is refused (deleted there, or not
        // selectable); Trash is still searched and named.
        let s = Setup::new(
            "server-refused-folder",
            vec![Fault::RefuseCommand {
                folder: None,
                text: "Archive".into(),
            }],
        );
        let original = s.only(s.work);
        s.move_on_server("Work", "Trash");
        let got = s.engine.fetch_body_following(original.0).expect("followed");
        assert_eq!(got.failure, Some(SyncErrorKind::MessageInTrash));
        assert_eq!(got.moved_to, Some(s.trash.0));
    }

    #[test]
    fn a_stale_stored_trash_copy_isnt_believed_over_the_server() {
        // #1107 review: Trash was synced with the message in it, then it
        // left Trash for a folder that isn't searched. The server's Trash is
        // asked first, so the open says "moved or deleted", not "Trash".
        let s = Setup::new("server-stale-trash", vec![]);
        let original = s.only(s.work);
        s.move_on_server("Work", "Trash");
        s.engine.sync_folder_now(s.trash.0).expect("trash synced");
        assert_eq!(s.uids(s.trash).len(), 1, "a stored Trash copy");
        s.move_on_server("Trash", "Other");
        let got = s.engine.fetch_body_following(original.0).expect("followed");
        assert_eq!(got.failure, Some(SyncErrorKind::MessageGone));
        assert_eq!(got.moved_to, None);
    }

    #[test]
    fn the_same_message_id_from_someone_else_or_another_date_is_not_followed() {
        // A spoof copies the Message-ID; From or Date gives it away.
        let spoof = RAW.replace("Mon, 1 Jan 2024 10:00:00", "Mon, 1 Jan 2024 11:00:00");
        let s = Setup::with("server-spoof", vec![], vec![spoof.into_bytes()], None);
        let original = s.only(s.work);
        s.expunge("Work");
        let got = s.engine.fetch_body_following(original.0).expect("followed");
        assert_eq!(got.failure, Some(SyncErrorKind::MessageGone));
        assert_eq!(got.moved_to, None);
    }

    #[test]
    fn a_failed_lookup_says_moved_or_deleted() {
        // The server refuses the search: the open gives today's answer, never a new error.
        let s = Setup::new(
            "server-refused",
            vec![Fault::RefuseCommand {
                folder: None,
                text: "HEADER Message-ID".into(),
            }],
        );
        let original = s.only(s.work);
        s.move_on_server("Work", "Archive");
        let got = s.engine.fetch_body_following(original.0).expect("followed");
        assert_eq!(got.failure, Some(SyncErrorKind::MessageGone));
    }

    #[test]
    fn a_hostile_message_id_keeps_the_command_well_formed() {
        // Quotes, a backslash, CRLF-looking text and non-ASCII in the Message-ID: sent as a quoted string or
        // literal, so the search still runs and nothing panics.
        let hostile = RAW.replace(
            "<moved@example.org>",
            &format!("<a\"b\\\\c ){}\u{e9}@example.org>", "x".repeat(300)),
        );
        let s = Setup::with("server-hostile", vec![], Vec::new(), None);
        s.deliver("Work", hostile.into_bytes());
        assert_eq!(s.engine.sync_folder(s.work.0), Ok(1));
        let hostile_row = s.row_for_uid(s.work, 2);
        s.expunge_uid("Work", 2);
        let got = s
            .engine
            .fetch_body_following(hostile_row.0)
            .expect("followed");
        assert_eq!(got.failure, Some(SyncErrorKind::MessageGone));
    }
}

/// #1454, #1548: the shown notifications known to be no longer new, by
/// account and key, read from the local database only; unknown keys and
/// those past the cap are kept, never withdrawn on a guess.
#[test]
fn no_longer_new_returns_only_mail_known_read_and_nothing_past_the_cap() {
    let path =
        std::env::temp_dir().join(format!("mailcrane-ffi-still-new-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Me".into(),
            email: "me@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 587,
            smtp_security: Security::Starttls,
            username: "me@example.org".into(),
        })
        .expect("account");
    let inbox = store
        .upsert_folder(&NewFolder {
            account_id: account,
            remote_name: "INBOX".into(),
            display_name: "Inbox".into(),
            delimiter: Some("/".into()),
            role: Some(mailcrane_store::FolderRole::Inbox),
            uidvalidity: Some(1),
            uidnext: Some(3),
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    let message = |uid: u32, seen: bool| {
        store
            .upsert_message_header(&mailcrane_store::NewMessageHeader {
                folder_id: inbox,
                uid,
                message_id_header: Some(format!("<{uid}@example.net>")),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: "x".into(),
                from_name: None,
                from_addr: Some("ann@example.net".into()),
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date: 1_790_000_000,
                internal_date: 1_790_000_000,
                size: 10,
                flags: mailcrane_store::Flags {
                    seen,
                    ..mailcrane_store::Flags::default()
                },
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .expect("message")
    };
    message(1, false);
    message(2, true);
    drop(store);
    let engine = SyncEngine::new(
        path.to_string_lossy().into_owned(),
        Arc::new(Collect::default()),
    );
    let shown = |key: &str| ShownNotification {
        account_id: account.0,
        key: key.to_string(),
    };
    let (unread, read, unknown) = (
        shown("<1@example.net>"),
        shown("<2@example.net>"),
        shown("<9@example.net>"),
    );
    // The read one in another account's name is no copy of it.
    let elsewhere = ShownNotification {
        account_id: account.0 + 1,
        key: read.key.clone(),
    };

    assert_eq!(
        engine.no_longer_new(vec![
            read.clone(),
            unknown.clone(),
            unread.clone(),
            elsewhere
        ]),
        Ok(vec![read.clone()])
    );
    assert_eq!(engine.no_longer_new(vec![]), Ok(vec![]));

    // A hand-built list longer than the cap: the read message sits past it,
    // so it isn't returned.
    let mut many: Vec<ShownNotification> = (0..MAX_STILL_NEW - 1)
        .map(|i| shown(&format!("<filler-{i}@example.net>")))
        .collect();
    many.push(unread);
    many.push(read);
    assert_eq!(many.len(), MAX_STILL_NEW + 1);
    assert_eq!(engine.no_longer_new(many), Ok(vec![]));
    let _ = std::fs::remove_file(&path);
}
