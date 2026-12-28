//! Background body downloads (M4-25) through the FFI, against the fake IMAP
//! and JMAP servers.

use super::tests::Collect;
use super::*;
use crate::secrets::{share_for_test, SecretStoreLease};
use mailcrane_core::sync::prefetch::{PrefetchLimits, MIN_FREE_BYTES};
use mailcrane_store::{BodyState, NewAccount, NewFolder};
use mailcrane_testkit::{FakeImap, Fault};
use std::time::Instant;

pub(super) fn on_wifi() -> DeviceConditions {
    DeviceConditions {
        setting: BackgroundDownload::WifiOnly,
        unmetered: true,
        battery_saver: false,
        free_bytes: 10 * MIN_FREE_BYTES,
    }
}

pub(super) fn runtime_for_fakes() -> tokio::runtime::Runtime {
    runtime_for_fakes_with(1)
}

/// A runtime for fake servers with `workers` threads. A test whose client
/// threads keep several connections busy at once gives the fake more than
/// one, so a starved CI runner can't hold every connection behind one
/// worker until the client's command timeout (#2356).
pub(super) fn runtime_for_fakes_with(workers: usize) -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("runtime")
}

pub(super) fn raws(count: usize) -> Vec<Vec<u8>> {
    (1..=count)
        .map(|n| format!("Subject: Message {n}\r\n\r\nBody {n}\r\n").into_bytes())
        .collect()
}

/// An engine with one IMAP account whose INBOX is on `imap`, and the lease
/// on the secret store that holds its password (#1927): bind it first, so
/// it drops after the engine.
pub(super) fn imap_engine(
    dir: &tempfile::TempDir,
    imap: &FakeImap,
) -> (SecretStoreLease, Arc<SyncEngine>, String, FolderId) {
    imap_engine_with(dir, imap, Arc::new(Collect::default()))
}

/// [`imap_engine`] sending events to `listener`.
pub(super) fn imap_engine_with(
    dir: &tempfile::TempDir,
    imap: &FakeImap,
    listener: Arc<dyn CoreEventListener>,
) -> (SecretStoreLease, Arc<SyncEngine>, String, FolderId) {
    let path = dir.path().join("p.db").to_string_lossy().into_owned();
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
            role: Some(FolderRole::Inbox),
            uidvalidity: None,
            uidnext: None,
            highestmodseq: None,
            is_subscribed: true,
            selectable: true,
            virtual_role: None,
        })
        .expect("folder");
    drop(store);
    let lease = share_for_test();
    let engine = SyncEngine::new(path.clone(), listener);
    *engine.extra_root_cert.lock().expect("lock") = Some(imap.root_cert_der().to_vec());
    (lease, engine, path, folder)
}

fn cached(path: &str, folder: FolderId) -> usize {
    Store::open(path)
        .expect("store")
        .list_messages(folder, 1000, 0)
        .expect("list")
        .iter()
        .filter(|m| m.body_state == BodyState::Fetched)
        .count()
}

/// How long a wait may go without progress before the test calls it a hang.
const STALLED: Duration = Duration::from_secs(60);
/// A cap on any one wait however steady its progress: only a hang guard.
const HANG_GUARD: Duration = Duration::from_secs(300);

/// Polls `done` every `poll` until it holds. A loaded CI runner can be many
/// times slower than a quiet machine (#388), so there is no tight deadline:
/// the wait fails only when `progress` has not risen for [`STALLED`], or
/// after [`HANG_GUARD`] in all. A fast run returns as soon as `done` holds.
fn wait_while_progressing(
    what: &str,
    poll: Duration,
    mut progress: impl FnMut() -> usize,
    mut done: impl FnMut() -> bool,
) {
    let started = Instant::now();
    let mut last = progress();
    let mut last_rise = started;
    while !done() {
        let now = progress();
        if now > last {
            last = now;
            last_rise = Instant::now();
        }
        assert!(
            last_rise.elapsed() < STALLED,
            "{what}: no progress for {STALLED:?} (stuck at {last})"
        );
        assert!(
            started.elapsed() < HANG_GUARD,
            "{what}: not done after {HANG_GUARD:?} (at {last})"
        );
        std::thread::sleep(poll);
    }
}

/// Waits for every running download to finish, for as long as bodies keep
/// arriving in `folder`.
fn wait_for_downloads(engine: &SyncEngine, path: &str, folder: FolderId) {
    wait_while_progressing(
        "downloads",
        Duration::from_millis(50),
        || cached(path, folder),
        || engine.prefetch.wait(Duration::ZERO),
    );
}

#[test]
fn a_sync_on_wifi_downloads_recent_bodies_so_opening_needs_no_network() {
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(30))
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, folder) = imap_engine(&dir, &imap);

    // Until the app reports the conditions, nothing is downloaded.
    assert_eq!(engine.sync_folder(folder.0), Ok(30));
    wait_for_downloads(&engine, &path, folder);
    assert_eq!(cached(&path, folder), 0);
    // Nor on mobile data with the default setting, nor with "Never".
    for conditions in [
        DeviceConditions {
            unmetered: false,
            ..on_wifi()
        },
        DeviceConditions {
            setting: BackgroundDownload::Never,
            ..on_wifi()
        },
    ] {
        engine.set_device_conditions(conditions);
        assert!(engine.sync_folder(folder.0).is_ok());
        wait_for_downloads(&engine, &path, folder);
        assert_eq!(cached(&path, folder), 0);
    }

    engine.set_device_conditions(on_wifi());
    assert!(engine.sync_folder(folder.0).is_ok());
    wait_for_downloads(&engine, &path, folder);
    assert_eq!(cached(&path, folder), 30);
    // Nothing became \Seen on the server.
    for uid in 1..=30 {
        let flags = runtime
            .block_on(imap.mailbox().flags("INBOX", uid))
            .expect("flags");
        assert!(!flags.iter().any(|f| f == "\\Seen"), "uid {uid}");
    }

    // Opening a downloaded message connects to nothing.
    let message = Store::open(&path)
        .expect("store")
        .list_messages(folder, 1, 0)
        .expect("list")
        .pop()
        .expect("a message");
    let connections = imap.connections_accepted();
    assert_eq!(engine.fetch_body(message.id.0), Ok(()));
    assert_eq!(imap.connections_accepted(), connections);
}

#[test]
fn opening_a_message_during_a_slow_download_waits_for_at_most_one_batch() {
    let runtime = runtime_for_fakes();
    // Every command takes 60 ms; 200 messages are 10 batches of 20.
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
    let (_lease, engine, path, folder) = imap_engine(&dir, &imap);
    assert_eq!(engine.sync_folder(folder.0), Ok(200));
    // The message the download would reach last, and the account's gate:
    // looked up now, so no store read after the download starts lets more
    // batches run before the open.
    let store = Store::open(&path).expect("store");
    let last = mailcrane_core::sync::prefetch::candidates(
        &store,
        folder,
        unix_now(),
        &PrefetchLimits::default(),
        &std::collections::HashSet::new(),
    )
    .expect("candidates")
    .pop()
    .expect("a candidate");
    let account = store
        .get_folder(folder)
        .expect("read")
        .expect("folder")
        .details
        .account_id;
    drop(store);
    let gate = engine.account_lock(account);

    // Since the sync, every UID FETCH is a download batch, or the open's.
    let uid_fetches = |imap: &FakeImap, runtime: &tokio::runtime::Handle| {
        runtime
            .block_on(imap.received_commands())
            .iter()
            .filter(|c| c.as_str() == "UID FETCH")
            .count()
    };
    let synced_fetches = uid_fetches(&imap, runtime.handle());
    engine.set_device_conditions(on_wifi());
    engine.prefetch_after_sync(folder);
    // Polled often, so the open below comes soon after the first batch. The
    // first batch is the first progress there is, so only the stall guard
    // (connecting, logging in, one batch) applies here.
    wait_while_progressing(
        "the first batch",
        Duration::from_millis(5),
        || 0,
        || cached(&path, folder) >= 20,
    );

    // Opening announces itself on the account's gate, and from then on the
    // download starts no new batch. Count the batches at that very moment,
    // from inside the announcement: on a loaded runner the open's local reads
    // before it can take as long as several batches (#388), and an open that
    // announced late, or not at all, must fail here.
    let at_announce = Arc::new(std::sync::Mutex::new(None::<usize>));
    {
        let at_announce = at_announce.clone();
        let imap = imap.clone();
        let handle = runtime.handle().clone();
        gate.set_on_announce(Some(Box::new(move || {
            let count = uid_fetches(&imap, &handle);
            at_announce
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get_or_insert(count);
        })));
    }
    assert_eq!(engine.fetch_body(last.id.0), Ok(()));
    gate.set_on_announce(None);
    let before = at_announce
        .lock()
        .expect("lock")
        .expect("opening didn't announce itself")
        .saturating_sub(synced_fetches);
    assert!(before < 10, "the download is still running");
    // At most the batch that had just been sent, then the open's own fetch.
    let after = uid_fetches(&imap, runtime.handle()).saturating_sub(synced_fetches);
    assert!(
        after <= before + 2,
        "{before} fetches when opening announced itself, {after} after"
    );
    // The open's own fetch comes after its announcement.
    assert!(
        after > before,
        "the open fetched before it announced itself"
    );
    assert!(cached(&path, folder) < 200);
    // The download then carries on to the end.
    wait_for_downloads(&engine, &path, folder);
    assert_eq!(cached(&path, folder), 200);
}

#[test]
fn battery_saver_and_low_storage_stop_downloads() {
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(5))
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, folder) = imap_engine(&dir, &imap);
    assert_eq!(engine.sync_folder(folder.0), Ok(5));
    for conditions in [
        DeviceConditions {
            battery_saver: true,
            ..on_wifi()
        },
        DeviceConditions {
            free_bytes: MIN_FREE_BYTES,
            ..on_wifi()
        },
    ] {
        engine.set_device_conditions(conditions);
        engine.prefetch_after_sync(folder);
        wait_for_downloads(&engine, &path, folder);
        assert_eq!(cached(&path, folder), 0);
    }
    // Messages older than the age limit are left too.
    engine.prefetch.set_limits(PrefetchLimits {
        max_age_secs: -3600,
        ..PrefetchLimits::default()
    });
    engine.set_device_conditions(on_wifi());
    engine.prefetch_after_sync(folder);
    wait_for_downloads(&engine, &path, folder);
    assert_eq!(cached(&path, folder), 0);
}

#[test]
fn a_jmap_inbox_is_downloaded_too_without_setting_seen() {
    use mailcrane_testkit::{FakeEmail, FakeJmap};
    let runtime = runtime_for_fakes();
    let emails: Vec<FakeEmail> = (1..=3)
        .map(|n| FakeEmail {
            id: format!("m{n}"),
            mailbox_id: "mb-inbox".into(),
            received_at: format!("2026-11-2{n}T08:00:00Z"),
            subject: format!("Hello {n}"),
            from: "bob@example.net".into(),
            seen: false,
            raw: format!("From: bob@example.net\r\nSubject: Hello {n}\r\n\r\nJMAP body {n}\r\n"),
        })
        .collect();
    let server = runtime.block_on(async {
        let mut builder = FakeJmap::builder().user("ana@example.org", "pw");
        for email in emails {
            builder = builder.email(email);
        }
        builder.start().await.expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("j.db").to_string_lossy().into_owned();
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
    let _lease = share_for_test();
    let engine = SyncEngine::new(path.clone(), Arc::new(Collect::default()));
    *engine.extra_root_cert.lock().expect("lock") = Some(server.root_cert_der().to_vec());
    // The fake's dates are fixed; don't let the age limit depend on today.
    engine.prefetch.set_limits(PrefetchLimits {
        max_age_secs: i64::MAX,
        ..PrefetchLimits::default()
    });
    engine.set_device_conditions(on_wifi());

    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    assert_eq!(engine.sync_folder(inbox), Ok(3));
    wait_for_downloads(&engine, &path, FolderId(inbox));
    assert_eq!(cached(&path, FolderId(inbox)), 3);
    for n in 1..=3 {
        let keywords = server.email_keywords(&format!("m{n}")).expect("email");
        assert!(!keywords.iter().any(|k| k == "$seen"), "m{n}: {keywords:?}");
    }
}

#[test]
fn live_updates_and_a_download_share_one_writer_and_never_hit_busy() {
    let runtime = runtime_for_fakes();
    // Slow enough that new mail arrives while the download runs.
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(200))
            .fault(Fault::Delay(Duration::from_millis(20)))
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let collect = Arc::new(Collect::default());
    let (_lease, engine, path, folder) = imap_engine_with(&dir, &imap, collect.clone());
    let account = Store::open(&path)
        .expect("store")
        .get_folder(folder)
        .expect("read")
        .expect("folder")
        .details
        .account_id;
    assert_eq!(engine.sync_folder(folder.0), Ok(200));
    assert_eq!(engine.start_live_updates(account.0), Ok(()));

    engine.set_device_conditions(on_wifi());
    engine.prefetch_after_sync(folder);
    // New mail while the download runs: live updates store it (and start
    // downloads of their own, which join the running one).
    for n in 201..=205 {
        runtime.block_on(imap.mailbox().deliver(
            "INBOX",
            format!("Subject: Message {n}\r\n\r\nBody {n}\r\n").into_bytes(),
        ));
        std::thread::sleep(Duration::from_millis(150));
    }
    let stored = || {
        Store::open(&path)
            .expect("store")
            .list_uids(folder)
            .expect("uids")
            .len()
    };
    wait_while_progressing(
        "live updates and downloads",
        Duration::from_millis(50),
        || stored() + cached(&path, folder),
        || stored() >= 205 && cached(&path, folder) >= 200 && engine.prefetch.wait(Duration::ZERO),
    );
    // Downloads started by the last live sync may still be running.
    wait_for_downloads(&engine, &path, folder);
    engine.stop_live_updates(account.0);

    // The new messages were downloaded too (the window moves with them).
    let fresh = Store::open(&path)
        .expect("store")
        .list_messages(folder, 1000, 0)
        .expect("list")
        .into_iter()
        .filter(|m| m.details.uid > 200)
        .filter(|m| m.body_state == BodyState::Fetched)
        .count();
    assert_eq!(fresh, 5);
    let errors: Vec<CoreEvent> = collect
        .0
        .lock()
        .expect("lock")
        .iter()
        .filter(|e| matches!(e, CoreEvent::SyncError { .. }))
        .cloned()
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
}

/// A message of about 1.5 MiB, over the body download's size limit: a
/// short text part and an inline image (#2052).
fn too_big_with_text(word: &str) -> Vec<u8> {
    let mut raw = format!(
        "From: Bob <bob@example.org>\r\nTo: alice@example.org\r\n\
         Subject: Holiday photo\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/related; boundary=\"bb\"\r\n\r\n\
         --bb\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nLook at the {word}\r\n\
         --bb\r\nContent-Type: image/jpeg\r\nContent-Transfer-Encoding: base64\r\n\
         Content-Disposition: inline\r\n\r\n"
    )
    .into_bytes();
    let line = b"QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2xtbm9wcXJzdHV2d3h5ejAxMjM0\r\n";
    while raw.len() < 1536 * 1024 {
        raw.extend_from_slice(line);
    }
    raw.extend_from_slice(b"--bb--\r\n");
    raw
}

/// The UIDs of `folder`'s messages whose words include `word`.
fn found(path: &str, folder: FolderId, word: &str) -> Vec<u32> {
    Store::open(path)
        .expect("store")
        .search_messages(&mailcrane_store::SearchFilter {
            account: None,
            account_name: None,
            folder: Some(folder),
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
        .iter()
        .map(|m| m.details.uid)
        .collect()
}

/// Whether the fake server was asked for any part's content by number.
fn asked_for_a_part(runtime: &tokio::runtime::Runtime, imap: &FakeImap) -> bool {
    runtime
        .block_on(imap.received_fetch_items())
        .iter()
        .any(|items| items.contains("BODY.PEEK[1"))
}

#[test]
fn mail_too_big_to_download_is_text_indexed_under_the_same_conditions() {
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", vec![too_big_with_text("aardwolf")])
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, folder) = imap_engine(&dir, &imap);
    let idle = |engine: &SyncEngine| {
        wait_while_progressing(
            "text index",
            Duration::from_millis(50),
            || 0,
            || engine.prefetch.wait(Duration::ZERO),
        );
    };
    // Until the app reports, and whenever the conditions stop the body
    // download, no text is fetched either.
    assert_eq!(engine.sync_folder(folder.0), Ok(1));
    idle(&engine);
    for conditions in [
        DeviceConditions {
            unmetered: false,
            ..on_wifi()
        },
        DeviceConditions {
            setting: BackgroundDownload::Never,
            ..on_wifi()
        },
        DeviceConditions {
            battery_saver: true,
            ..on_wifi()
        },
        DeviceConditions {
            free_bytes: MIN_FREE_BYTES,
            ..on_wifi()
        },
    ] {
        engine.set_device_conditions(conditions);
        engine.prefetch_after_sync(folder);
        idle(&engine);
        assert!(!asked_for_a_part(&runtime, &imap), "{conditions:?}");
    }
    assert!(found(&path, folder, "aardwolf").is_empty());

    engine.set_device_conditions(on_wifi());
    engine.prefetch_after_sync(folder);
    idle(&engine);
    assert_eq!(found(&path, folder, "aardwolf"), [1]);
    // Only the text part, peeked: the body stays not downloaded and the
    // message unread on the server.
    assert_eq!(cached(&path, folder), 0);
    let items = runtime.block_on(imap.received_fetch_items());
    assert!(
        items.iter().any(|i| i.contains("BODY.PEEK[1]<0.262144>")),
        "{items:?}"
    );
    assert!(
        !items.iter().any(|i| i.contains("BODY.PEEK[]")),
        "{items:?}"
    );
    let flags = runtime
        .block_on(imap.mailbox().flags("INBOX", 1))
        .expect("flags");
    assert!(!flags.iter().any(|f| f == "\\Seen"), "{flags:?}");
    // The list row gets a preview it had none of.
    let row = Store::open(&path)
        .expect("store")
        .list_messages(folder, 1, 0)
        .expect("list")
        .pop()
        .expect("a message");
    assert!(
        row.details.snippet.contains("aardwolf"),
        "{}",
        row.details.snippet
    );
    // A later run has nothing to fetch again.
    let asked = items.len();
    engine.prefetch_after_sync(folder);
    idle(&engine);
    assert_eq!(runtime.block_on(imap.received_fetch_items()).len(), asked);
}

/// How many part fetches the fake server has seen.
fn part_fetches(runtime: &tokio::runtime::Runtime, imap: &FakeImap) -> usize {
    runtime
        .block_on(imap.received_fetch_items())
        .iter()
        .filter(|items| items.contains("BODY.PEEK[1"))
        .count()
}

/// Sets the dates and state of the messages by UID (#2124 tests).
fn set_message(path: &str, uid: u32, internal_date: i64, reopen_text: bool) {
    let db = rusqlite::Connection::open(path).expect("db");
    db.execute(
        "UPDATE messages SET internal_date = ?1 WHERE uid = ?2",
        rusqlite::params![internal_date, uid],
    )
    .expect("date");
    if reopen_text {
        db.execute(
            "UPDATE messages SET text_state = 0, text_dropped = 0 WHERE uid = ?1",
            rusqlite::params![uid],
        )
        .expect("state");
    }
}

/// #2124: while the account's text is full, a candidate older than all of it
/// is not fetched (the server sees no fetch for it) and is marked dropped,
/// and a newer one is fetched and pushes the oldest text out, so the newest
/// mail stays searchable.
#[test]
fn a_full_text_budget_skips_older_mail_without_a_fetch_and_a_newer_one_evicts() {
    const BUDGET: u64 = 30;
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder(
                "INBOX",
                vec![
                    too_big_with_text("aardwolf"),
                    too_big_with_text("okapi"),
                    too_big_with_text("quokka"),
                ],
            )
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, folder) = imap_engine(&dir, &imap);
    assert_eq!(engine.sync_folder(folder.0), Ok(3));
    for (uid, date) in [(1, 1000), (2, 2000), (3, 3000)] {
        set_message(&path, uid, date, false);
    }
    // One message a batch: the newest (uid 3) is fetched first and fills the
    // budget as far as the gate can tell (a text part may be 256 KiB).
    engine.prefetch.set_limits(PrefetchLimits {
        max_age_secs: i64::MAX,
        batch: 1,
        text_budget: BUDGET,
        ..PrefetchLimits::default()
    });
    engine.set_device_conditions(on_wifi());
    let idle = |engine: &SyncEngine| {
        wait_while_progressing(
            "text index",
            Duration::from_millis(50),
            || 0,
            || engine.prefetch.wait(Duration::ZERO),
        );
    };
    engine.prefetch_after_sync(folder);
    idle(&engine);
    assert_eq!(part_fetches(&runtime, &imap), 1, "only the newest is asked");
    assert_eq!(found(&path, folder, "quokka"), [3]);
    assert!(found(&path, folder, "okapi").is_empty());
    assert!(found(&path, folder, "aardwolf").is_empty());
    let store = Store::open(&path).expect("store");
    let dropped = |uid: u32| -> (i64, i64) {
        rusqlite::Connection::open(&path)
            .expect("db")
            .query_row(
                "SELECT text_state, text_dropped FROM messages WHERE uid = ?1",
                rusqlite::params![uid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .expect("row")
    };
    assert_eq!(dropped(1), (3, 1));
    assert_eq!(dropped(2), (3, 1));
    assert_eq!(dropped(3).1, 0);
    // A later run has nothing left to try.
    engine.prefetch_after_sync(folder);
    idle(&engine);
    assert_eq!(part_fetches(&runtime, &imap), 1);

    // A message newer than the indexed one is fetched, and the oldest text
    // goes to keep the account within the budget.
    set_message(&path, 1, 4000, true);
    engine.prefetch_after_sync(folder);
    idle(&engine);
    assert_eq!(part_fetches(&runtime, &imap), 2);
    assert_eq!(found(&path, folder, "aardwolf"), [1]);
    assert!(found(&path, folder, "quokka").is_empty(), "evicted");
    let account = store
        .get_folder(folder)
        .expect("f")
        .expect("f")
        .details
        .account_id;
    assert!(store.indexed_text_bytes(account).expect("sum") <= BUDGET);
    assert_eq!(dropped(3), (3, 1));

    // A run that finds nothing to fetch still brings an account that is
    // over its budget (a run killed between a batch and its enforcement)
    // back within it.
    engine.prefetch.set_limits(PrefetchLimits {
        max_age_secs: i64::MAX,
        batch: 1,
        text_budget: 0,
        ..PrefetchLimits::default()
    });
    engine.prefetch_after_sync(folder);
    idle(&engine);
    assert_eq!(store.indexed_text_bytes(account).expect("sum"), 0);
    assert!(found(&path, folder, "aardwolf").is_empty());
    assert_eq!(part_fetches(&runtime, &imap), 2);
}

/// Stops the engine's downloads at the first `MessagesChanged` (#2891
/// review test).
#[derive(Default)]
struct StopAtFirstChange(std::sync::OnceLock<Arc<Prefetcher>>);

impl CoreEventListener for StopAtFirstChange {
    fn on_event(&self, event: CoreEvent) {
        if matches!(event, CoreEvent::MessagesChanged { .. }) {
            if let Some(prefetch) = self.0.get() {
                prefetch.stop();
            }
        }
    }
}

/// #2891 review: an account far over its text budget is brought back one
/// 500-row chunk a pass, under the account's lock, so a stop between two
/// chunks ends the run (the rest waits for the next run) instead of every
/// chunk running back to back after the run.
#[test]
fn a_stop_between_two_budget_chunks_ends_the_drop() {
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", Vec::new())
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(StopAtFirstChange::default());
    let (_lease, engine, path, folder) = imap_engine_with(&dir, &imap, listener.clone());
    assert_eq!(engine.sync_folder(folder.0), Ok(0));
    let store = Store::open(&path).expect("store");
    for uid in 1..=1_200u32 {
        let id = store
            .upsert_message_header(&mailcrane_store::NewMessageHeader {
                folder_id: folder,
                uid,
                message_id_header: Some(format!("<m{uid}@example.org>")),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: format!("Subject {uid}"),
                from_name: Some("Bob".into()),
                from_addr: Some("bob@example.org".into()),
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date: i64::from(uid),
                internal_date: i64::from(uid),
                size: 10,
                flags: mailcrane_store::Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .expect("header");
        assert!(store
            .index_text_part(id, "0123456789", mailcrane_store::TextState::TextPart)
            .expect("text"));
    }
    let account = store
        .get_folder(folder)
        .expect("f")
        .expect("f")
        .details
        .account_id;
    assert_eq!(store.indexed_text_bytes(account).expect("sum"), 12_000);
    engine.prefetch.set_limits(PrefetchLimits {
        max_age_secs: i64::MAX,
        batch: 1,
        text_budget: 0,
        ..PrefetchLimits::default()
    });
    assert!(listener.0.set(engine.prefetch.clone()).is_ok());
    engine.set_device_conditions(on_wifi());
    engine.prefetch_after_sync(folder);
    assert!(engine.prefetch.wait(Duration::from_secs(60)), "run ended");
    // One chunk of 500 went before the stop; the other 700 rows keep their
    // text for the next run.
    assert_eq!(store.indexed_text_bytes(account).expect("sum"), 7_000);
    let dropped: i64 = rusqlite::Connection::open(&path)
        .expect("db")
        .query_row(
            "SELECT count(*) FROM messages WHERE text_dropped = 1",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(dropped, 500);
}

#[test]
fn search_may_ask_the_server_unasked_only_on_a_network_the_setting_allows() {
    // #2052 part D: the conditions last reported decide; none reported
    // means no.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("p.db").to_string_lossy().into_owned();
    let engine = SyncEngine::new(path, Arc::new(Collect::default()));
    assert!(!engine.search_may_ask_server());
    let metered = DeviceConditions {
        unmetered: false,
        ..on_wifi()
    };
    for (conditions, allowed) in [
        (on_wifi(), true),
        (metered, false),
        (
            DeviceConditions {
                setting: BackgroundDownload::Always,
                ..metered
            },
            true,
        ),
        (
            DeviceConditions {
                setting: BackgroundDownload::Never,
                ..on_wifi()
            },
            true,
        ),
        (
            DeviceConditions {
                setting: BackgroundDownload::Never,
                ..metered
            },
            false,
        ),
        (
            DeviceConditions {
                battery_saver: true,
                free_bytes: 0,
                ..on_wifi()
            },
            true,
        ),
    ] {
        engine.set_device_conditions(conditions);
        assert_eq!(engine.search_may_ask_server(), allowed, "{conditions:?}");
    }
}

#[test]
fn the_end_of_a_background_run_is_said_and_its_text_is_no_longer_unsearched() {
    // #2052 part D: search's line counts the message until the run indexes
    // its text, and hears when the run ends.
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", vec![too_big_with_text("okapi")])
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let events = Arc::new(Collect::default());
    let (_lease, engine, path, folder) = imap_engine_with(&dir, &imap, events.clone());
    let account = Store::open(&path)
        .expect("store")
        .get_folder(folder)
        .expect("folder")
        .expect("a folder")
        .details
        .account_id;
    assert_eq!(engine.sync_folder(folder.0), Ok(1));
    let unsearched = || {
        crate::search::search_unsearched_count(path.clone(), Some(account.0), None, "okapi".into())
    };
    assert_eq!(unsearched(), 1);
    assert!(!engine.downloading_in_background(Some(account.0)));
    assert!(!engine.downloading_in_background(None));

    engine.set_device_conditions(on_wifi());
    engine.prefetch_after_sync(folder);
    wait_while_progressing(
        "text index",
        Duration::from_millis(50),
        || 0,
        || engine.prefetch.wait(Duration::ZERO),
    );
    assert_eq!(found(&path, folder, "okapi"), [1]);
    assert_eq!(unsearched(), 0);
    assert!(!engine.downloading_in_background(Some(account.0)));
    assert!(!engine.downloading_in_background(None));
    let ended = events
        .0
        .lock()
        .expect("events")
        .iter()
        .filter(|e| {
            matches!(e, CoreEvent::BackgroundDownloadEnded { account_id } if *account_id == account.0)
        })
        .count();
    assert_eq!(ended, 1);
}

#[test]
fn a_background_run_that_panics_still_says_it_ended() {
    // #2052 review: search's "Getting their text now." line must not stay
    // on after a run that unwound.
    let events = Arc::new(Collect::default());
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let guard = super::prefetch::RunEnded {
        done: done.clone(),
        listener: events.clone(),
        account: 4,
    };
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _ended = guard;
        panic!("a download that panics");
    }));
    assert!(unwound.is_err());
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));
    let events = events.0.lock().expect("events");
    assert!(matches!(
        events.as_slice(),
        [CoreEvent::BackgroundDownloadEnded { account_id: 4 }]
    ));
}

#[test]
fn a_jmap_email_too_big_to_download_is_text_indexed_too() {
    use mailcrane_testkit::{FakeEmail, FakeJmap};
    let runtime = runtime_for_fakes();
    let raw = String::from_utf8(too_big_with_text("aardwolf")).expect("ascii");
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .email(FakeEmail {
                id: "m1".into(),
                mailbox_id: "mb-inbox".into(),
                received_at: "2024-01-01T10:00:00Z".into(),
                subject: "Holiday photo".into(),
                from: "bob@example.org".into(),
                seen: false,
                raw,
            })
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("j.db").to_string_lossy().into_owned();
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
    let _lease = share_for_test();
    let engine = SyncEngine::new(path.clone(), Arc::new(Collect::default()));
    *engine.extra_root_cert.lock().expect("lock") = Some(server.root_cert_der().to_vec());
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    let folder = FolderId(inbox);
    let idle = |engine: &SyncEngine| {
        wait_while_progressing(
            "text index",
            Duration::from_millis(50),
            || 0,
            || engine.prefetch.wait(Duration::ZERO),
        );
    };
    // Until the app reports, nothing is fetched.
    assert_eq!(engine.sync_folder(inbox), Ok(1));
    idle(&engine);
    assert!(found(&path, folder, "aardwolf").is_empty());

    engine.set_device_conditions(on_wifi());
    engine.prefetch_after_sync(folder);
    idle(&engine);
    assert_eq!(found(&path, folder, "aardwolf").len(), 1);
    // The text values alone: no blob was downloaded, and the email is still
    // unread on the server.
    assert_eq!(cached(&path, folder), 0);
    let requests = runtime.block_on(server.requests());
    assert!(
        !requests.iter().any(|r| r.path.starts_with("/download/")),
        "a download"
    );
    let keywords = server.email_keywords("m1").expect("email");
    assert!(!keywords.iter().any(|k| k == "$seen"), "{keywords:?}");
    // A later run asks for nothing again.
    let text_calls = || {
        server
            .api_bodies()
            .iter()
            .filter(|b| b.contains("fetchTextBodyValues"))
            .count()
    };
    let asked = text_calls();
    assert_eq!(asked, 1);
    engine.prefetch_after_sync(folder);
    idle(&engine);
    assert_eq!(text_calls(), asked);
}

/// #2458: a call the user waits for, announced while the text pass is
/// between two of its `Email/get` calls, gets the account's lock after the
/// call in flight and before the next one, not after the whole batch; then
/// the pass finishes with every email indexed. Ordered by the fake server's
/// hold and the gate's queue, with no clock.
#[test]
fn a_call_the_user_waits_for_runs_between_two_text_calls_of_a_batch() {
    use mailcrane_testkit::{FakeEmail, FakeJmap, Hold};
    let runtime = runtime_for_fakes();
    let hold = Hold::new();
    let raw = String::from_utf8(too_big_with_text("aardwolf")).expect("ascii");
    let server = runtime.block_on(async {
        let mut builder =
            FakeJmap::builder()
                .user("ana@example.org", "pw")
                .fault(Fault::HoldOnce {
                    text: "fetchTextBodyValues".into(),
                    hold: hold.clone(),
                });
        for n in 1..=4 {
            builder = builder.email(FakeEmail {
                id: format!("m{n}"),
                mailbox_id: "mb-inbox".into(),
                received_at: format!("2024-01-0{n}T10:00:00Z"),
                subject: "Holiday photo".into(),
                from: "bob@example.org".into(),
                seen: false,
                raw: raw.clone(),
            });
        }
        builder.start().await.expect("fake jmap")
    });
    // One email per call: four text calls in the batch.
    server.set_max_objects_in_get(1);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("j.db").to_string_lossy().into_owned();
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
    let _lease = share_for_test();
    let engine = SyncEngine::new(path.clone(), Arc::new(Collect::default()));
    *engine.extra_root_cert.lock().expect("lock") = Some(server.root_cert_der().to_vec());
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    let folder = FolderId(inbox);
    assert_eq!(engine.sync_folder(inbox), Ok(4));
    let gate = engine.account_lock(account);
    let text_calls = {
        let server = server.clone();
        move || {
            server
                .api_bodies()
                .iter()
                .filter(|b| b.contains("fetchTextBodyValues"))
                .count()
        }
    };

    engine.set_device_conditions(on_wifi());
    engine.prefetch_after_sync(folder);
    // The first text call is in flight, held by the server.
    runtime.block_on(hold.reached());
    let (seen_tx, seen_rx) = std::sync::mpsc::channel();
    let foreground = {
        let gate = gate.clone();
        std::thread::spawn(move || {
            let guard = gate.lock();
            let _ = seen_tx.send(text_calls());
            drop(guard);
        })
    };
    // It is announced and queued behind the batch, which still holds the
    // lock for the call in flight.
    until_gate_queued(&gate, 1);
    assert!(seen_rx.try_recv().is_err(), "it took a held lock");
    hold.release();
    assert_eq!(
        seen_rx.recv_timeout(Duration::from_secs(60)),
        Ok(1),
        "the call ran between the first text call and the second"
    );
    foreground.join().expect("foreground");
    // The pass goes on to the end.
    wait_while_progressing(
        "text index",
        Duration::from_millis(50),
        || 0,
        || engine.prefetch.wait(Duration::ZERO),
    );
    assert_eq!(found(&path, folder, "aardwolf").len(), 4);
    assert_eq!(
        server
            .api_bodies()
            .iter()
            .filter(|b| b.contains("fetchTextBodyValues"))
            .count(),
        4
    );
}

/// Waits until `gate` has queued `n` calls (#2470), failing after 60 s.
fn until_gate_queued(gate: &super::prefetch::AccountGate, n: usize) {
    let until = Instant::now() + Duration::from_secs(60);
    while gate.queued() < n {
        assert!(
            Instant::now() < until,
            "only {} of {n} queued",
            gate.queued()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A current-thread runtime for `AccountGate::lock_within`, which needs
/// one that isn't the caller's own.
fn waiter_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

#[test]
fn a_call_counts_as_queued_once_it_waits_in_the_lock_queue() {
    // #2470: `lock` counts on the poll that queued it, and the wake-up
    // that hands it the lock still comes after that poll.
    let gate = Arc::new(super::prefetch::AccountGate::default());
    let held = gate.lock();
    assert_eq!(gate.queued(), 0, "a free lock taken at once never counts");
    let (got_tx, got_rx) = std::sync::mpsc::channel();
    let waiter = {
        let gate = gate.clone();
        std::thread::spawn(move || {
            let _guard = gate.lock();
            let _ = got_tx.send(());
        })
    };
    until_gate_queued(&gate, 1);
    assert!(got_rx.try_recv().is_err(), "it took a held lock");
    drop(held);
    got_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the queued call got the lock once it was let go");
    waiter.join().expect("waiter");
    assert_eq!(gate.queued(), 1, "each call counts once");
    assert!(gate.is_free());
}

#[test]
fn a_bounded_wait_counts_as_queued_once_it_waits_in_the_lock_queue() {
    // #2470: the same for `lock_within`, through `Deadline::lock_queued`.
    let gate = Arc::new(super::prefetch::AccountGate::default());
    {
        let runtime = waiter_runtime();
        let mut deadline = super::deadline::Deadline::start(Duration::from_secs(30));
        let guard = gate.lock_within(&runtime, &mut deadline, || None);
        assert!(guard.is_some());
    }
    assert_eq!(gate.queued(), 0, "a free lock taken at once never counts");
    let held = gate.lock();
    let (got_tx, got_rx) = std::sync::mpsc::channel();
    let waiter = {
        let gate = gate.clone();
        std::thread::spawn(move || {
            let runtime = waiter_runtime();
            let mut deadline = super::deadline::Deadline::start(Duration::from_secs(30));
            let guard = gate.lock_within(&runtime, &mut deadline, || None);
            let _ = got_tx.send(guard.is_some());
        })
    };
    until_gate_queued(&gate, 1);
    assert!(got_rx.try_recv().is_err(), "it took a held lock");
    drop(held);
    assert_eq!(
        got_rx.recv_timeout(Duration::from_secs(30)),
        Ok(true),
        "the queued wait got the lock once it was let go"
    );
    waiter.join().expect("waiter");
    assert_eq!(gate.queued(), 1, "each call counts once");
    assert!(gate.is_free());
}

#[test]
fn a_bounded_wait_that_gives_up_still_counts_once() {
    // #2470: `queued` counts queuings, not calls still waiting.
    let gate = Arc::new(super::prefetch::AccountGate::default());
    let held = gate.lock();
    let runtime = waiter_runtime();
    let mut deadline = super::deadline::Deadline::start(Duration::from_millis(100));
    assert!(gate.lock_within(&runtime, &mut deadline, || None).is_none());
    assert_eq!(gate.queued(), 1);
    drop(held);
    assert!(gate.is_free());
}

#[test]
fn the_lock_is_taken_on_a_spawn_blocking_thread() {
    // #2493 review: a runtime's blocking thread may block for the user's
    // lock, as with tokio's `blocking_lock`. `AccountGate::lock` runs the
    // same code in tests as shipped. (Background work's `lock_background`
    // is `WriteLock::blocking_lock`, tested on such a thread in
    // mailcrane-core.)
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let gate = Arc::new(super::prefetch::AccountGate::default());
    let base = gate.queued();
    let held = gate.lock();
    let user = {
        let gate = gate.clone();
        runtime.spawn_blocking(move || {
            let _guard = gate.lock();
        })
    };
    until_gate_queued(&gate, base + 1);
    drop(held);
    runtime
        .block_on(async { tokio::time::timeout(Duration::from_secs(30), user).await })
        .expect("the user's call got the lock")
        .expect("no panic on a blocking thread");
    assert!(gate.is_free());
}

#[test]
fn the_lock_is_refused_inside_a_runtime_as_tokio_refuses_it() {
    // Like tokio's `blocking_lock`, the user's call refuses to block a
    // runtime's async context: a panic, not a worker parked behind a holder
    // that may need it.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let gate = super::prefetch::AccountGate::default();
    let held = gate.lock();
    let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runtime.block_on(async {
            let _guard = gate.lock();
        })
    }));
    assert!(refused.is_err(), "blocking inside a runtime is refused");
    drop(held);
    assert!(gate.is_free());
}

/// #2144: "Still indexing." is true only while a run covers a folder that
/// holds a message the search has not looked into: a run for the inbox
/// leaves the Archive's unsearched message as it is. The expected flag is
/// stated per scenario; the messages are the ones this test inserts (the
/// inbox's has its body stored, the Archive's has not).
#[test]
fn indexing_text_for_query_follows_the_folder_the_run_covers() {
    use mailcrane_store::{Flags, FolderRole, NewAccount, NewFolder, NewMessageHeader, Security};
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("i.db").to_string_lossy().into_owned();
    let store = Store::open(&path).expect("store");
    let account = |email: &str| {
        store
            .insert_account(&NewAccount {
                display_name: email.into(),
                email: email.into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: email.into(),
            })
            .expect("account")
    };
    let folder = |account_id, name: &str, role| {
        store
            .upsert_folder(&NewFolder {
                account_id,
                remote_name: name.into(),
                display_name: name.into(),
                delimiter: Some("/".into()),
                role,
                uidvalidity: Some(1),
                uidnext: Some(10),
                highestmodseq: None,
                is_subscribed: true,
                selectable: true,
                virtual_role: None,
            })
            .expect("folder")
    };
    let message_with = |folder_id: FolderId, uid: u32, message_id: String| {
        store
            .upsert_message_header(&NewMessageHeader {
                folder_id,
                uid,
                message_id_header: Some(message_id),
                in_reply_to: None,
                references_json: "[]".into(),
                thread_id: None,
                subject: "Hello".into(),
                from_name: None,
                from_addr: Some("bob@example.net".into()),
                to_json: "[]".into(),
                cc_json: "[]".into(),
                date: 1_700_000_000,
                internal_date: 1_700_000_000,
                size: 10,
                flags: Flags::default(),
                keywords_json: "[]".into(),
                has_attachments: false,
                snippet: String::new(),
                attachment_names: None,
            })
            .expect("message")
    };
    let message = |folder_id: FolderId, uid: u32| {
        message_with(
            folder_id,
            uid,
            format!("<{}-{uid}@example.org>", folder_id.0),
        )
    };
    let ann = account("ann@example.org");
    let ben = account("ben@example.com");
    let cy = account("cy@example.org");
    let ann_inbox = folder(ann, "INBOX", Some(FolderRole::Inbox));
    let ann_archive = folder(ann, "Archive", Some(FolderRole::Archive));
    let ben_inbox = folder(ben, "INBOX", Some(FolderRole::Inbox));
    let read = message(ann_inbox, 1);
    assert!(store
        .store_body(read, b"Subject: x\r\n\r\nlunch\r\n", 1)
        .expect("body"));
    message(ann_archive, 1);
    message(ben_inbox, 1);
    // One message stored in two folders (a Gmail-style account): the Archive
    // copy's text is searched, the inbox copy's is not (#2144).
    let cy_inbox = folder(cy, "INBOX", Some(FolderRole::Inbox));
    let cy_archive = folder(cy, "Archive", Some(FolderRole::Archive));
    message_with(cy_inbox, 1, "<shared@example.org>".into());
    let searched_copy = message_with(cy_archive, 1, "<shared@example.org>".into());
    assert!(store
        .store_body(searched_copy, b"Subject: x\r\n\r\nlunch\r\n", 1)
        .expect("body"));
    // An inbox whose one unsearched message had its text dropped for the
    // budget (#2890): a run for it won't index that text.
    let di = account("di@example.org");
    let di_inbox = folder(di, "INBOX", Some(FolderRole::Inbox));
    let dropped = message(di_inbox, 1);
    assert_eq!(
        store
            .mark_text_over_budget(di_inbox, &[dropped])
            .expect("over budget"),
        1
    );
    drop(store);
    let _lease = share_for_test();
    let engine = SyncEngine::new(path, Arc::new(Collect::default()));
    let any = |account_id: Option<i64>, query: &str| {
        engine.indexing_text_for_query(account_id, query.into())
    };
    // Dropping a held run wakes its thread, but the run counts until that
    // thread has ended: wait it out before a check it could flip (#3186).
    let wait_run_ended = |what: &str, account_id: i64| {
        wait_while_progressing(
            what,
            Duration::from_millis(10),
            || 0,
            || !engine.downloading_in_background(Some(account_id)),
        );
    };

    // Nothing runs: never "Still indexing.".
    assert!(!any(Some(ann.0), "lunch"));
    assert!(!any(None, "lunch"));

    // The inbox's run, whose messages are all searched: the Archive's
    // message stays unsearched, so the line says nothing about waiting.
    let inbox_run = engine.prefetch.hold_for_test(ann, ann_inbox);
    assert!(engine.downloading_in_background(Some(ann.0)));
    assert!(!any(Some(ann.0), "lunch"));
    // From the Unified Inbox the other account's unsearched inbox is not
    // covered by that run either.
    assert!(!any(None, "lunch"));
    drop(inbox_run);

    // The Archive's run covers the unsearched message.
    let archive_run = engine.prefetch.hold_for_test(ann, ann_archive);
    assert!(any(Some(ann.0), "lunch"));
    assert!(any(None, "lunch"));
    // The query's own filters narrow the folder's count: nothing of the
    // Archive matches `in:INBOX`, and a query with no word counts nothing.
    assert!(!any(Some(ann.0), "in:INBOX lunch"));
    assert!(!any(Some(ann.0), "is:unread"));
    // Another account's run for its own unsearched inbox counts from the
    // Unified Inbox only.
    let ben_run = engine.prefetch.hold_for_test(ben, ben_inbox);
    assert!(any(Some(ben.0), "lunch"));
    drop(archive_run);
    wait_run_ended("the archive run ending", ann.0);
    assert!(!any(Some(ann.0), "lunch"), "a run that ended says nothing");
    assert!(any(None, "lunch"), "the other account's run still counts");
    drop(ben_run);
    // Keyed on ben's own account: with `None` it would pass while another
    // account's run still counts.
    wait_run_ended("ben's run ending", ben.0);

    // The inbox copy of a message whose Archive copy is searched is no
    // unsearched text: the run for that inbox has nothing to index for the
    // search, which already counts the message as searched.
    let cy_run = engine.prefetch.hold_for_test(cy, cy_inbox);
    assert!(!any(Some(cy.0), "lunch"), "the Archive copy is searched");
    assert!(!any(None, "lunch"));
    drop(cy_run);
    wait_run_ended("cy's run ending", cy.0);

    // A dropped text is unsearched, but no run brings it while the budget
    // is full: the line says nothing about getting it (#2890).
    let path = engine.db_path.clone();
    assert_eq!(
        crate::search::search_unsearched_count(path.clone(), Some(di.0), None, "lunch".into()),
        1
    );
    assert_eq!(
        crate::search::search_budget_dropped_count(path, Some(di.0), None, "lunch".into()),
        1
    );
    let di_run = engine.prefetch.hold_for_test(di, di_inbox);
    assert!(!any(Some(di.0), "lunch"), "a dropped text isn't indexed");
    assert!(!any(None, "lunch"));
    drop(di_run);
}
