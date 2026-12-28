//! An open the server never answers gives up after the open limit of
//! silence, not after minutes of per-command limits and a retry (#2340).
//! Server search, and an open waiting behind a hung pooled job, too.
//!
//! The limit is shortened to [`LIMIT`] here; the spec's 20 s default is
//! checked in `deadline.rs`. Without the limit these calls took 30 s or
//! more (the connect timeout, or a 60 s command timeout, then the retry),
//! so [`CEILING`], below those, tells the two apart. A slow runner only
//! adds to what a call takes, so the tests judge the outcome (what it
//! returned, stored and reported) and keep only bounds it cannot break:
//! the lower one, and this ceiling (#2402).

use super::pool::{PoolConfig, Retry};
use super::prefetch_tests::{imap_engine, imap_engine_with, on_wifi, raws, runtime_for_fakes};
use super::push_tests::jmap_engine_with;
use super::tests::Collect;
use super::*;
use crate::secrets::SecretStoreLease;
use mailcrane_store::{NewAccount, Security};
use mailcrane_testkit::{FakeEmail, FakeImap, FakeJmap, Fault, Hold};
use std::time::Instant;

/// The open limit in these tests.
const LIMIT: Duration = Duration::from_secs(1);
/// The open limit of a test in which a real-time gap must stay shorter
/// than the limit (#2449): forty times a 200 ms pause, so only a stall of
/// the runner longer than 7.8 s, not 0.8 s, can pass for silence.
const SLOW_LIMIT: Duration = Duration::from_secs(8);
/// The pause before each chunk of an answer trickled under [`SLOW_LIMIT`]:
/// a fortieth of it.
const TRICKLE_EVERY: Duration = Duration::from_millis(200);
/// How many bytes the fake server's answer to the `SELECT` of a synced
/// two-message INBOX has (#2467): the `EXISTS`, `UIDVALIDITY`, `UIDNEXT`,
/// `PERMANENTFLAGS` and `HIGHESTMODSEQ` lines and the tagged `OK`.
const SELECT_ANSWER: usize = 172;
/// The longest a call that honours the limit may take, however slow the
/// runner: below the 30 s connect timeout and the 60 s command timeout an
/// unbounded call runs into, above any slow-runner delay seen (14 s).
const CEILING: Duration = Duration::from_secs(25);

fn timeout() -> Result<(), SyncFailure> {
    Err(SyncFailure::Failed {
        kind: SyncErrorKind::Timeout,
    })
}

fn shorten(engine: &SyncEngine) {
    engine.pool.set_config(PoolConfig {
        open_limit: LIMIT,
        ..PoolConfig::default()
    });
}

/// Gives `engine` the [`SLOW_LIMIT`], for a test whose server keeps
/// talking with [`TRICKLE_EVERY`] pauses (#2449, #2467).
fn lengthen(engine: &SyncEngine) {
    engine.pool.set_config(PoolConfig {
        open_limit: SLOW_LIMIT,
        ..PoolConfig::default()
    });
}

/// The first `SELECT`'s answer, [`SELECT_ANSWER`] bytes, in about 60
/// chunks [`TRICKLE_EVERY`] apart: some 12 s, longer than [`SLOW_LIMIT`],
/// never silent for more than a fortieth of it (#2467). The pauses are
/// the fake server's, so a fast runner can't shorten them.
fn select_trickling() -> Fault {
    Fault::TrickleOnce {
        text: "SELECT".into(),
        chunk: SELECT_ANSWER.div_ceil(60),
        every: TRICKLE_EVERY,
    }
}

fn within_bound(took: Duration) {
    assert!(
        took < CEILING,
        "gave up after {took:?}, not within {CEILING:?}"
    );
    assert!(took >= LIMIT, "gave up after {took:?}, before the limit");
}

/// The `SyncError` events the app was sent.
fn errors(listener: &Collect) -> Vec<SyncErrorKind> {
    listener
        .0
        .lock()
        .expect("events")
        .iter()
        .filter_map(|e| match e {
            CoreEvent::SyncError { kind, .. } => Some(*kind),
            _ => None,
        })
        .collect()
}

fn account_of(path: &str, folder: FolderId) -> AccountId {
    Store::open(path)
        .expect("store")
        .get_folder(folder)
        .expect("read")
        .expect("folder")
        .details
        .account_id
}

/// The ids of `folder`'s stored messages, newest first.
fn ids(path: &str, folder: FolderId) -> Vec<i64> {
    Store::open(path)
        .expect("store")
        .list_messages(folder, 1000, 0)
        .expect("list")
        .iter()
        .map(|m| m.id.0)
        .collect()
}

fn body_of(path: &str, id: i64) -> Option<Vec<u8>> {
    Store::open(path)
        .expect("store")
        .get_body(MessageId(id))
        .expect("read")
}

/// The account as `imap_engine` stored it, on `port`.
fn account_on(port: u16) -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: "alice@example.org".into(),
        imap_host: "localhost".into(),
        imap_port: port,
        imap_security: Security::Tls,
        smtp_host: "localhost".into(),
        smtp_port: 587,
        smtp_security: Security::Starttls,
        username: "alice@example.org".into(),
    }
}

/// Points the account from `from` to `to`: the same server and mail, on
/// another port, so only the opens see `to`'s faults (the sync before
/// them ran on `from`).
fn move_account(path: &str, account: AccountId, from: u16, to: u16) {
    Store::open(path)
        .expect("store")
        .update_account_servers(account, &account_on(from), &account_on(to), false)
        .expect("moved")
        .expect("the account was there");
}

fn fake(runtime: &tokio::runtime::Runtime, count: usize) -> FakeImap {
    runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(count))
            .start()
            .await
            .expect("fake imap")
    })
}

/// A second server on `imap`'s mail with `fault`.
fn twin(runtime: &tokio::runtime::Runtime, imap: &FakeImap, fault: Fault) -> FakeImap {
    runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .mailbox(imap.mailbox())
            .fault(fault)
            .start()
            .await
            .expect("fake imap")
    })
}

/// An engine whose INBOX of `count` messages is synced from a fake server,
/// with its events in the returned listener.
struct Synced {
    _lease: SecretStoreLease,
    engine: Arc<SyncEngine>,
    path: String,
    folder: FolderId,
    account: AccountId,
    listener: Arc<Collect>,
    imap: FakeImap,
    _dir: tempfile::TempDir,
}

fn synced(runtime: &tokio::runtime::Runtime, count: usize) -> Synced {
    let imap = fake(runtime, count);
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (lease, engine, path, folder) = imap_engine_with(&dir, &imap, listener.clone());
    assert_eq!(engine.sync_folder(folder.0), Ok(count as u32));
    shorten(&engine);
    let account = account_of(&path, folder);
    // Only the sync's events so far; the tests count the open's.
    listener.0.lock().expect("events").clear();
    Synced {
        _lease: lease,
        engine,
        path,
        folder,
        account,
        listener,
        imap,
        _dir: dir,
    }
}

impl Synced {
    /// Moves the account to `twin`, a server with a fault on the same mail.
    fn move_to(&self, twin: &FakeImap) {
        move_account(
            &self.path,
            self.account,
            self.imap.addr().port(),
            twin.addr().port(),
        );
        *self.engine.extra_root_cert.lock().expect("lock") = Some(twin.root_cert_der().to_vec());
    }

    /// Moves the account to a port that accepts connections (the system
    /// does, from its backlog) and never writes a byte.
    fn move_to_silence(&self) -> std::net::TcpListener {
        let silent = std::net::TcpListener::bind(("localhost", 0)).expect("listener");
        let port = silent.local_addr().expect("port").port();
        move_account(&self.path, self.account, self.imap.addr().port(), port);
        silent
    }
}

#[test]
fn open_gives_up_on_a_server_that_accepts_and_never_writes() {
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let _silent = s.move_to_silence();
    let id = ids(&s.path, s.folder)[0];

    let started = Instant::now();
    assert_eq!(s.engine.fetch_body(id), timeout());
    within_bound(started.elapsed());
    assert_eq!(errors(&s.listener), vec![SyncErrorKind::Timeout], "once");
    assert!(!s.engine.pool.is_open(s.account));
    assert_eq!(body_of(&s.path, id), None);
}

#[test]
fn open_gives_up_when_select_is_never_answered() {
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let hold = Hold::new();
    let held = twin(
        &runtime,
        &s.imap,
        Fault::HoldOnce {
            text: "SELECT".into(),
            hold: hold.clone(),
        },
    );
    s.move_to(&held);
    let id = ids(&s.path, s.folder)[0];

    let started = Instant::now();
    assert_eq!(s.engine.fetch_body(id), timeout());
    within_bound(started.elapsed());
    assert_eq!(errors(&s.listener), vec![SyncErrorKind::Timeout], "once");
    // The connection given up on is gone, never reused.
    assert!(!s.engine.pool.is_open(s.account));
    assert_eq!(s.engine.pool.opened(s.account), 1, "no retry after it");
    hold.release();

    // The next open connects afresh and loads the message.
    assert_eq!(s.engine.fetch_body(id), Ok(()));
    assert_eq!(s.engine.pool.opened(s.account), 2);
    assert!(body_of(&s.path, id).is_some());
}

#[test]
fn open_gives_up_when_uid_fetch_is_never_answered() {
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let hold = Hold::new();
    let held = twin(
        &runtime,
        &s.imap,
        Fault::HoldOnce {
            text: "UID FETCH".into(),
            hold: hold.clone(),
        },
    );
    s.move_to(&held);
    let id = ids(&s.path, s.folder)[0];

    let started = Instant::now();
    assert_eq!(s.engine.fetch_body(id), timeout());
    within_bound(started.elapsed());
    assert_eq!(errors(&s.listener), vec![SyncErrorKind::Timeout], "once");
    assert!(!s.engine.pool.is_open(s.account));
    // Nothing half stored.
    assert_eq!(body_of(&s.path, id), None);
    hold.release();
}

#[test]
fn open_gives_up_at_once_without_looking_on_the_server_for_a_move() {
    // A timeout isn't "gone": the follow path's 10 s lookup never starts.
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let _silent = s.move_to_silence();
    let id = ids(&s.path, s.folder)[0];

    let started = Instant::now();
    assert_eq!(
        s.engine.fetch_body_following(id).map(|_| ()),
        timeout(),
        "the open's failure, not a follow's"
    );
    within_bound(started.elapsed());
    assert_eq!(errors(&s.listener), vec![SyncErrorKind::Timeout]);
}

#[test]
fn open_gives_up_for_each_of_two_queued_opens_from_its_own_start() {
    // Cards of one conversation opened together (#2220) take turns on the
    // account's connection; the second must not wait a full limit after
    // the first.
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let _silent = s.move_to_silence();
    let list = ids(&s.path, s.folder);

    let took: Vec<(Result<(), SyncFailure>, Duration)> = std::thread::scope(|scope| {
        let opens: Vec<_> = list
            .iter()
            .map(|&id| {
                let engine = &s.engine;
                scope.spawn(move || {
                    let started = Instant::now();
                    (engine.fetch_body(id), started.elapsed())
                })
            })
            .collect();
        opens
            .into_iter()
            .map(|open| open.join().expect("open"))
            .collect()
    });
    for (result, took) in took {
        assert_eq!(result, timeout());
        within_bound(took);
    }
    assert_eq!(
        errors(&s.listener),
        vec![SyncErrorKind::Timeout, SyncErrorKind::Timeout],
        "one event per open"
    );
}

#[test]
fn open_gives_up_while_a_hung_pooled_job_holds_the_connection() {
    // A background download (prefetch) stuck on a silent server holds the
    // account's connection for up to its 60 s command limit; an open
    // arriving then gives up within its own limit, without touching it.
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let id = ids(&s.path, s.folder)[0];
    let cert = s.engine.extra_root_cert();
    let (started_tx, started_rx) = std::sync::mpsc::channel();

    std::thread::scope(|scope| {
        let hung = scope.spawn(|| {
            let store = Store::open(&s.path).expect("store");
            let login = || imap_login(&store, s.account, cert.as_deref());
            s.engine
                .pool
                .run(s.account, login, Retry::Idempotent, &(), |_session, ()| {
                    let _ = started_tx.send(());
                    Box::pin(async {
                        tokio::time::sleep(LIMIT * 3).await;
                        Ok(())
                    })
                })
        });
        started_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the hung job holds the connection");
        let started = Instant::now();
        assert_eq!(s.engine.fetch_body(id), timeout());
        within_bound(started.elapsed());
        assert!(hung.join().expect("hung job").is_ok());
    });
    assert_eq!(errors(&s.listener), vec![SyncErrorKind::Timeout], "once");
    // The waiting open never touched the connection: the hung job's is
    // still there.
    assert!(s.engine.pool.is_open(s.account));
    assert_eq!(s.engine.pool.opened(s.account), 1);
}

#[test]
fn open_gives_up_not_to_a_run_of_short_jobs() {
    // Short pooled jobs back to back from two threads, until the open has
    // returned: none holds the connection long, and an open among them gets
    // its turn rather than losing every hand-over (#2340 review). Waiting
    // for the turn counts as silence, so an open that lost every hand-over
    // would fail with `Timeout`: `Ok(())` is the proof, however long it took
    // (#2402).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    // One starved second on a slow runner is not a failure (#2391).
    s.engine.pool.set_config(PoolConfig {
        open_limit: LIMIT * 4,
        ..PoolConfig::default()
    });
    let id = ids(&s.path, s.folder)[0];
    let cert = s.engine.extra_root_cert();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let ran = std::sync::atomic::AtomicUsize::new(0);

    std::thread::scope(|scope| {
        let busy = || {
            let store = Store::open(&s.path).expect("store");
            let login = || imap_login(&store, s.account, cert.as_deref());
            let until = Instant::now() + Duration::from_secs(60);
            while Instant::now() < until && !stop.load(std::sync::atomic::Ordering::SeqCst) {
                let done =
                    s.engine
                        .pool
                        .run(s.account, login, Retry::Idempotent, &(), |_session, ()| {
                            Box::pin(async {
                                tokio::time::sleep(Duration::from_millis(20)).await;
                                Ok(())
                            })
                        });
                assert!(done.is_ok());
                ran.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        };
        scope.spawn(busy);
        scope.spawn(busy);
        while ran.load(std::sync::atomic::Ordering::SeqCst) < 4 {
            std::thread::yield_now();
        }
        // The busy threads have run 4 jobs by now and go on until `stop`,
        // so the contest is live for the whole open.
        let opened = s.engine.fetch_body(id);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(opened, Ok(()));
    });
    assert_eq!(errors(&s.listener), vec![], "no error");
}

#[test]
fn open_gives_up_not_on_a_body_that_keeps_arriving() {
    // Slow but steady: a chunk every fortieth of the limit, longer than the
    // limit in all. Silence is what's limited, not time. The limit is
    // [`SLOW_LIMIT`], so only a runner stall of 7.8 s, not 0.8 s, passes
    // for silence (#2467).
    let runtime = runtime_for_fakes();
    let raw = format!(
        "Subject: Long\r\n\r\n{}\r\n",
        "a steady line of the body\r\n".repeat(40)
    )
    .into_bytes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", vec![raw.clone()])
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, folder) = imap_engine(&dir, &imap);
    assert_eq!(engine.sync_folder(folder.0), Ok(1));
    lengthen(&engine);
    let account = account_of(&path, folder);
    // About 1.1 kB of body in chunks of a fiftieth of it, so more than 50
    // pauses of [`TRICKLE_EVERY`] for the whole answer: over 10 s.
    let trickle = twin(
        &runtime,
        &imap,
        Fault::TrickleOnce {
            text: "UID FETCH".into(),
            chunk: raw.len() / 50,
            every: TRICKLE_EVERY,
        },
    );
    move_account(&path, account, imap.addr().port(), trickle.addr().port());
    *engine.extra_root_cert.lock().expect("lock") = Some(trickle.root_cert_der().to_vec());
    let id = ids(&path, folder)[0];

    let started = Instant::now();
    assert_eq!(engine.fetch_body(id), Ok(()));
    assert!(
        started.elapsed() > SLOW_LIMIT,
        "the body trickled for longer than the limit: {:?}",
        started.elapsed()
    );
    assert_eq!(body_of(&path, id).as_deref(), Some(raw.as_slice()));
}

#[test]
fn open_gives_up_not_before_retrying_a_connection_the_server_closed() {
    // A reused connection the server closed fails fast: the retry on a new
    // connection still runs within the limit.
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let dropping = twin(
        &runtime,
        &s.imap,
        Fault::DropAfterCommandOnce("UID FETCH".into()),
    );
    s.move_to(&dropping);
    let id = ids(&s.path, s.folder)[0];

    assert_eq!(s.engine.fetch_body(id), Ok(()));
    assert_eq!(s.engine.pool.opened(s.account), 2, "retried once");
    assert!(body_of(&s.path, id).is_some());
    assert!(errors(&s.listener).is_empty());
}

#[test]
fn open_gives_up_on_a_server_search_never_answered() {
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let hold = Hold::new();
    let held = twin(
        &runtime,
        &s.imap,
        Fault::HoldOnce {
            text: "SEARCH".into(),
            hold: hold.clone(),
        },
    );
    s.move_to(&held);

    let started = Instant::now();
    assert_eq!(
        s.engine
            .search_server(s.folder.0, "Message".into())
            .map(|_| ()),
        timeout()
    );
    within_bound(started.elapsed());
    assert_eq!(errors(&s.listener), vec![SyncErrorKind::Timeout], "once");
    assert!(!s.engine.pool.is_open(s.account));
    hold.release();
}

#[test]
fn open_gives_up_on_a_jmap_server_search_never_answered() {
    let runtime = runtime_for_fakes();
    let hold = Hold::new();
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .email(FakeEmail {
                id: "m1".into(),
                mailbox_id: "mb-inbox".into(),
                received_at: "2026-11-21T08:00:00Z".into(),
                subject: "Hello".into(),
                from: "bob@example.net".into(),
                seen: false,
                raw: "From: bob@example.net\r\nSubject: Hello\r\n\r\nBody\r\n".into(),
            })
            // Only the search's request names the word searched for.
            .fault(Fault::HoldOnce {
                text: "needle".into(),
                hold: hold.clone(),
            })
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, _path, account) = jmap_engine_with(&dir, &server, listener.clone());
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    assert_eq!(engine.sync_folder(inbox), Ok(1));
    shorten(&engine);
    listener.0.lock().expect("events").clear();

    let started = Instant::now();
    assert_eq!(
        engine.search_server(inbox, "needle".into()).map(|_| ()),
        timeout()
    );
    within_bound(started.elapsed());
    assert_eq!(errors(&listener), vec![SyncErrorKind::Timeout], "once");
    hold.release();
}

#[test]
fn open_gives_up_on_a_jmap_download_never_answered() {
    let runtime = runtime_for_fakes();
    let hold = Hold::new();
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .email(FakeEmail {
                id: "m1".into(),
                mailbox_id: "mb-inbox".into(),
                received_at: "2026-11-21T08:00:00Z".into(),
                subject: "Hello".into(),
                from: "bob@example.net".into(),
                seen: false,
                raw: "From: bob@example.net\r\nSubject: Hello\r\n\r\nBody\r\n".into(),
            })
            .fault(Fault::HoldOnce {
                text: "/download/".into(),
                hold: hold.clone(),
            })
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, path, account) = jmap_engine_with(&dir, &server, listener.clone());
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    assert_eq!(engine.sync_folder(inbox), Ok(1));
    shorten(&engine);
    listener.0.lock().expect("events").clear();
    let id = ids(&path, FolderId(inbox))[0];

    let started = Instant::now();
    assert_eq!(engine.fetch_body(id), timeout());
    within_bound(started.elapsed());
    assert_eq!(errors(&listener), vec![SyncErrorKind::Timeout], "once");
    assert_eq!(body_of(&path, id), None);
    hold.release();

    // Retry: the server answers now.
    assert_eq!(engine.fetch_body(id), Ok(()));
    assert!(body_of(&path, id).is_some());
}

/// The pool's config for the reused-connection tests: a limit long enough
/// for a new connection's TLS login on a slow machine in what is left of
/// it, and the `NOOP` check on any connection idle for 50 ms.
fn reusing(engine: &SyncEngine, limit: Duration) {
    engine.pool.set_config(PoolConfig {
        open_limit: limit,
        check_after: Duration::from_millis(50),
        ..PoolConfig::default()
    });
}

#[test]
fn open_gives_up_not_on_a_reused_connection_the_network_dropped() {
    // A connection idle long enough to be checked, whose server no longer
    // answers (a carrier NAT dropped it): the `NOOP` check gives up on it
    // after a quarter of the limit and a new connection loads the body
    // (#2340 review).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    // A quarter of it for the check leaves 6 s for the new connection's
    // TLS login on a loaded runner (#2379).
    let limit = LIMIT * 8;
    reusing(&s.engine, limit);
    let hold = Hold::new();
    let held = twin(
        &runtime,
        &s.imap,
        Fault::HoldOnce {
            text: "NOOP".into(),
            hold: hold.clone(),
        },
    );
    s.move_to(&held);
    let list = ids(&s.path, s.folder);
    assert_eq!(s.engine.fetch_body(list[0]), Ok(()));
    assert_eq!(s.engine.pool.opened(s.account), 1);
    std::thread::sleep(Duration::from_millis(200));

    // No bound on how long it took (#2379): a loaded runner's new TLS
    // login can take most of what is left. The outcome is the proof: a check
    // that waited out the whole limit leaves the new connection no time,
    // so the load would fail with `Timeout`, not load on a second one.
    assert_eq!(s.engine.fetch_body(list[1]), Ok(()));
    assert_eq!(s.engine.pool.opened(s.account), 2, "a new connection");
    assert!(body_of(&s.path, list[1]).is_some());
    assert!(errors(&s.listener).is_empty());
    hold.release();
}

#[test]
fn open_gives_up_not_on_a_reused_connection_silent_mid_job() {
    // A reused connection, too recently used to be checked, that the
    // server no longer answers: the open gives up on it after half the
    // limit and loads the body on a new one (#2340 review).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let limit = LIMIT * 8;
    s.engine.pool.set_config(PoolConfig {
        open_limit: limit,
        ..PoolConfig::default()
    });
    let hold = Hold::new();
    let held = twin(
        &runtime,
        &s.imap,
        Fault::HoldOnce {
            text: "SELECT".into(),
            hold: hold.clone(),
        },
    );
    s.move_to(&held);
    // A connection to keep: logged in, nothing selected yet.
    let store = Store::open(&s.path).expect("store");
    let cert = s.engine.extra_root_cert();
    let login = || imap_login(&store, s.account, cert.as_deref());
    let kept = s
        .engine
        .pool
        .run(s.account, login, Retry::Idempotent, &(), |_session, ()| {
            Box::pin(async { Ok(()) })
        });
    assert!(kept.is_ok());
    let id = ids(&s.path, s.folder)[0];

    let started = Instant::now();
    assert_eq!(s.engine.fetch_body(id), Ok(()));
    let took = started.elapsed();
    assert!(took >= limit / 2, "gave up on it after {took:?}");
    // The outcome is the proof (#2402): `Ok(())` on a second connection. Only
    // the ceiling bounds it, below the 30 s and 60 s timeouts.
    assert!(took < CEILING, "loaded after {took:?}");
    assert_eq!(s.engine.pool.opened(s.account), 2, "a new connection");
    assert!(body_of(&s.path, id).is_some());
    assert!(errors(&s.listener).is_empty());
    hold.release();
}

#[test]
fn open_gives_up_not_while_the_open_before_it_is_still_downloading() {
    // Two cards of one conversation (#2220) on a slow but working server:
    // the first body arrives a chunk every fortieth of the limit, for more
    // than the limit; the second open waits for the connection all that
    // time and must not count it as silence (#2340 review). The limit is
    // [`SLOW_LIMIT`] and the second starts once the first is heard, not
    // after a sleep, so a slow runner can't decide it (#2449).
    let runtime = runtime_for_fakes();
    let raw = |n: usize| {
        format!(
            "Subject: Long {n}\r\n\r\n{}\r\n",
            "a steady line of the body\r\n".repeat(40)
        )
        .into_bytes()
    };
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", vec![raw(1), raw(2)])
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, path, folder) = imap_engine_with(&dir, &imap, listener.clone());
    assert_eq!(engine.sync_folder(folder.0), Ok(2));
    engine.pool.set_config(PoolConfig {
        open_limit: SLOW_LIMIT,
        ..PoolConfig::default()
    });
    listener.0.lock().expect("events").clear();
    let account = account_of(&path, folder);
    // About 50 chunks of 22 bytes, 200 ms apart: some 10 s, longer than
    // the limit, never silent for more than a fortieth of it. The pauses
    // are the fake server's, so a faster runner doesn't shorten them.
    let trickle = twin(
        &runtime,
        &imap,
        Fault::TrickleOnce {
            text: "UID FETCH".into(),
            chunk: raw(1).len() / 50,
            every: Duration::from_millis(200),
        },
    );
    move_account(&path, account, imap.addr().port(), trickle.addr().port());
    *engine.extra_root_cert.lock().expect("lock") = Some(trickle.root_cert_der().to_vec());
    let list = ids(&path, folder);
    let before = engine.pool.holder_heard(account);

    // Timed from before the first open starts, so the whole trickle falls
    // inside and no stall of the runner before the second starts shortens
    // it; read as soon as the second returns, before the first is joined,
    // so a second that skipped the queue still fails it (#2471 review).
    let started = Instant::now();
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| engine.fetch_body(list[0]));
        // The first holds the connection and hears its server; the second
        // queues behind it.
        until_heard_by_the_pool(&engine, account, before);
        let second = engine.fetch_body(list[1]);
        let took = started.elapsed();
        (first.join().expect("first"), (second, took))
    });
    assert_eq!(first, Ok(()));
    assert_eq!(second.0, Ok(()), "the second open, after {:?}", second.1);
    // The only bound on time, a lower one: the wait outlasted the limit.
    assert!(
        second.1 > SLOW_LIMIT,
        "it waited past the limit: {:?}",
        second.1
    );
    assert!(errors(&listener).is_empty());
    assert!(body_of(&path, list[1]).is_some());
}

#[test]
fn open_gives_up_on_a_jmap_search_and_still_threads_what_it_stored() {
    // A JMAP search that stored a new email's header and then hears
    // nothing (the keyword refresh of a stored match is held): the header
    // stays stored and is threaded, as after a sync that failed (#1930).
    let runtime = runtime_for_fakes();
    let hold = Hold::new();
    let email = |id: &str, subject: &str, at: &str| FakeEmail {
        id: id.into(),
        mailbox_id: "mb-inbox".into(),
        received_at: at.into(),
        subject: subject.into(),
        from: "bob@example.net".into(),
        seen: false,
        raw: format!("From: bob@example.net\r\nSubject: {subject}\r\n\r\nBody\r\n"),
    };
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .email(email("m1", "Hello needle", "2026-11-21T08:00:00Z"))
            .email(email("m3", "Other", "2026-11-21T09:00:00Z"))
            // Only the refresh of m1's keywords asks for m1 alone; the
            // sync asks for both stored emails at once.
            .fault(Fault::HoldOnce {
                text: "[\"m1\"]".into(),
                hold: hold.clone(),
            })
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, path, account) = jmap_engine_with(&dir, &server, listener.clone());
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    assert_eq!(engine.sync_folder(inbox), Ok(2));
    shorten(&engine);
    // New since the sync: the search stores it.
    server.deliver(email("m2", "Hello needle again", "2026-11-22T08:00:00Z"));
    listener.0.lock().expect("events").clear();

    // Nothing holds the account's write lock, so the search cannot wait on
    // it: whatever it takes beyond the limit is the runner, not a lock wait
    // (#2402). A call past `CEILING` with this free is a product bug.
    let gate = engine.account_lock(account);
    assert!(gate.is_free(), "no holder: a lock wait is impossible");
    let started = Instant::now();
    assert_eq!(
        engine
            .search_server(inbox, "is:unread needle".into())
            .map(|_| ()),
        timeout()
    );
    within_bound(started.elapsed());
    assert_eq!(errors(&listener), vec![SyncErrorKind::Timeout], "once");
    let store = Store::open(&path).expect("store");
    let rows = store.jmap_rows(account, "m2").expect("rows");
    assert_eq!(rows.len(), 1, "the search stored m2");
    let header = store
        .get_message_header(rows[0].message_id)
        .expect("read")
        .expect("m2's header");
    assert!(header.details.thread_id.is_some(), "threaded");
    hold.release();
}

#[test]
fn open_gives_up_not_when_the_call_before_it_was_answered_late() {
    // The call holding the connection waits most of the limit for the
    // server, which then answers: the open queued behind it counts from
    // that answer, so it still has the whole limit for its own first
    // reply, slow but steady, a chunk every two fifths of the limit
    // (#2340 review). The limit is [`SLOW_LIMIT`], so the margins under it
    // are 1.6 s and 4.8 s, not 0.2 s and 0.6 s (#2467).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    lengthen(&s.engine);
    let trickle = twin(
        &runtime,
        &s.imap,
        Fault::TrickleOnce {
            text: "SELECT".into(),
            chunk: 64,
            every: SLOW_LIMIT * 2 / 5,
        },
    );
    s.move_to(&trickle);
    let id = ids(&s.path, s.folder)[0];
    let cert = s.engine.extra_root_cert();
    let (started_tx, started_rx) = std::sync::mpsc::channel();

    let opened = std::thread::scope(|scope| {
        let slow = scope.spawn(|| {
            let store = Store::open(&s.path).expect("store");
            let login = || imap_login(&store, s.account, cert.as_deref());
            s.engine
                .pool
                .run(s.account, login, Retry::Idempotent, &(), |session, ()| {
                    let _ = started_tx.send(());
                    Box::pin(async move {
                        tokio::time::sleep(SLOW_LIMIT * 4 / 5).await;
                        session.noop().await.map_err(CoreSyncError::from)
                    })
                })
        });
        started_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the slow call holds the connection");
        let opened = s.engine.fetch_body(id);
        assert!(slow.join().expect("slow call").is_ok());
        opened
    });
    assert_eq!(opened, Ok(()));
    assert!(errors(&s.listener).is_empty());
    assert!(body_of(&s.path, id).is_some());
}

// A server search waits for the account's write lock within the same
// limit (#2363): silence from the lock's holder counts, bytes it hears
// don't. Each search runs on a thread of its own, so a regression that
// waits without limit fails the test instead of hanging it.

/// How long a guarded search may take before the test calls it hung.
const HUNG: Duration = Duration::from_secs(40);

/// Searches `folder` for `query` on a thread of its own: the result and
/// how long it took. Fails the test if it takes longer than [`HUNG`].
fn search_guarded(
    engine: &Arc<SyncEngine>,
    folder: i64,
    query: &str,
) -> (Result<(), SyncFailure>, Duration) {
    let engine = engine.clone();
    let query = query.to_owned();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let started = Instant::now();
        let searched = engine.search_server(folder, query).map(|_| ());
        let _ = tx.send((searched, started.elapsed()));
    });
    rx.recv_timeout(HUNG)
        .expect("the search waited without limit behind the write lock")
}

/// Waits until a call on a connection of its own holds `gate` and shows
/// its bytes.
fn until_held_by_a_connection(gate: &super::prefetch::AccountGate) {
    let until = Instant::now() + Duration::from_secs(60);
    while gate.is_free() || gate.heard().is_none() {
        assert!(Instant::now() < until, "nothing took the lock");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits until a pooled call of `account` holds the connection and has
/// heard from its server: the pool shows a count other than `before` (what
/// it showed before that call started), with bytes in it (#2449).
fn until_heard_by_the_pool(engine: &SyncEngine, account: AccountId, before: Option<(u64, u64)>) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let now = engine.pool.holder_heard(account);
        if now != before && now.is_some_and(|(_, bytes)| bytes > 0) {
            return;
        }
        assert!(Instant::now() < until, "no call heard from its server");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Asserts that more than [`SLOW_LIMIT`] has passed since `started`, taken
/// before the holder whose answer trickles was started: the holder can't
/// let go before its trickle ends, so a runner stall at any point can't
/// make this fail, only lengthen it (#2471 review). Call it as soon as the
/// waiter returns, before joining the holder, or it proves nothing.
fn waited_past_the_limit(started: Instant) {
    let took = started.elapsed();
    assert!(took > SLOW_LIMIT, "it waited past the limit: {took:?}");
}

/// Waits until `hold`'s server has met the held command.
fn until_reached(runtime: &tokio::runtime::Runtime, hold: &Hold) {
    runtime
        .block_on(async { tokio::time::timeout(Duration::from_secs(30), hold.reached()).await })
        .expect("the server met the held command");
}

/// Waits until `n` calls the user waits for have been put in `gate`'s queue
/// ([`super::prefetch::AccountGate::queued`], #2470): once it returns, the
/// last of them is in the queue, ahead of any call started after this.
/// `n` counts from the gate's making, so a test takes `gate.queued()` as its
/// base first.
fn until_queued(gate: &super::prefetch::AccountGate, n: usize) {
    let until = Instant::now() + Duration::from_secs(60);
    while gate.queued() < n {
        assert!(
            Instant::now() < until,
            "only {} of {n} calls queued for the lock",
            gate.queued()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Holds `gate` on a thread of its own, showing no bytes, until the
/// returned sender is dropped or sent to.
fn hold_without_a_count(
    gate: &Arc<super::prefetch::AccountGate>,
) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (taken_tx, taken_rx) = std::sync::mpsc::channel();
    let holder = {
        let gate = gate.clone();
        std::thread::spawn(move || {
            let _held = gate.lock();
            let _ = taken_tx.send(());
            let _ = released.recv();
        })
    };
    taken_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the holder took the lock");
    (release, holder)
}

#[test]
fn search_gives_up_behind_a_sync_whose_server_went_silent() {
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let hold = Hold::new();
    let held = twin(
        &runtime,
        &s.imap,
        Fault::HoldOnce {
            text: "SELECT".into(),
            hold: hold.clone(),
        },
    );
    s.move_to(&held);
    let gate = s.engine.account_lock(s.account);
    let sync = {
        let engine = s.engine.clone();
        let folder = s.folder.0;
        std::thread::spawn(move || engine.sync_folder(folder))
    };
    until_reached(&runtime, &hold);
    until_held_by_a_connection(&gate);

    let (searched, took) = search_guarded(&s.engine, s.folder.0, "Message");
    assert_eq!(searched, timeout());
    within_bound(took);
    assert_eq!(errors(&s.listener), vec![SyncErrorKind::Timeout], "once");
    assert!(!gate.foreground_waiting(), "no longer counted as waiting");
    // It never ran: no connection of the pool's, and the sync still
    // holds the lock.
    assert_eq!(s.engine.pool.opened(s.account), 0);
    assert!(!gate.is_free());
    hold.release();
    assert!(sync.join().expect("sync").is_ok());
    // The search didn't take the lock after it gave up.
    assert!(gate.is_free());
    assert_eq!(s.engine.pool.opened(s.account), 0);
}

#[test]
fn search_waits_behind_a_sync_that_keeps_hearing_from_its_server() {
    // A long first sync on a healthy server: its SELECT's answer arrives a
    // few bytes every fortieth of the limit, for longer than the limit; the
    // search waits it out and then runs. The limit is [`SLOW_LIMIT`] and the
    // search starts once the sync shows bytes, so a slow runner can't
    // decide it (#2467).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    lengthen(&s.engine);
    let trickle = twin(&runtime, &s.imap, select_trickling());
    s.move_to(&trickle);
    let gate = s.engine.account_lock(s.account);
    // Timed from before the sync starts, so the whole trickle falls inside
    // and no stall of the runner before the search starts shortens it.
    let started = Instant::now();
    let sync = {
        let engine = s.engine.clone();
        let folder = s.folder.0;
        std::thread::spawn(move || engine.sync_folder(folder))
    };
    until_held_by_a_connection(&gate);

    let (searched, took) = search_guarded(&s.engine, s.folder.0, "Message");
    assert_eq!(searched, Ok(()), "after {took:?}");
    // The only bound on time, a lower one: the scenario outlasted the limit.
    waited_past_the_limit(started);
    assert!(sync.join().expect("sync").is_ok());
    assert!(errors(&s.listener).is_empty());
}

#[test]
fn search_waits_behind_a_pooled_job_that_keeps_hearing_from_its_server() {
    // A background download or a pooled job holds the lock and the
    // account's pooled connection, whose bytes the pool shows. As above:
    // [`SLOW_LIMIT`], and the search starts once the pool shows the job
    // hearing its server (#2467).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    lengthen(&s.engine);
    let trickle = twin(&runtime, &s.imap, select_trickling());
    s.move_to(&trickle);
    let gate = s.engine.account_lock(s.account);
    let before = s.engine.pool.holder_heard(s.account);
    // Timed from before the job starts, as above.
    let started = Instant::now();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let job = {
        let engine = s.engine.clone();
        let account = s.account;
        std::thread::spawn(move || {
            engine.with_session(account, move |_store, session, _listener| {
                let _ = started_tx.send(());
                Box::pin(async move {
                    session
                        .select("INBOX")
                        .await
                        .map(|_| ())
                        .map_err(CoreSyncError::from)
                })
            })
        })
    };
    started_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the pooled job holds the lock and the connection");
    assert!(!gate.is_free());
    until_heard_by_the_pool(&s.engine, s.account, before);

    let (searched, took) = search_guarded(&s.engine, s.folder.0, "Message");
    assert_eq!(searched, Ok(()), "after {took:?}");
    // The only bound on time, a lower one: the scenario outlasted the limit.
    waited_past_the_limit(started);
    assert!(job.join().expect("job").is_ok());
    assert!(errors(&s.listener).is_empty());
}

#[test]
fn search_gives_up_behind_a_holder_that_shows_no_count() {
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_without_a_count(&gate);

    let (searched, took) = search_guarded(&s.engine, s.folder.0, "Message");
    assert_eq!(searched, timeout());
    within_bound(took);
    assert_eq!(errors(&s.listener), vec![SyncErrorKind::Timeout], "once");
    assert!(!gate.foreground_waiting());
    drop(release);
    holder.join().expect("holder");
    assert!(gate.is_free());
    assert_eq!(s.engine.pool.opened(s.account), 0);
}

#[test]
fn search_gives_up_behind_two_holders_in_a_row_that_both_hear_nothing() {
    // Each holder's count reads 0: a new count isn't an answer, even one
    // that reads the same as the last.
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let gate = s.engine.account_lock(s.account);
    let hold_showing_zero = |release: std::sync::mpsc::Receiver<()>,
                             taken: std::sync::mpsc::Sender<()>| {
        let gate = gate.clone();
        std::thread::spawn(move || {
            let _held = gate.lock();
            gate.show_heard(Arc::new(std::sync::atomic::AtomicU64::new(0)));
            let _ = taken.send(());
            let _ = release.recv();
        })
    };
    let (release_first, first_released) = std::sync::mpsc::channel();
    let (first_tx, first_rx) = std::sync::mpsc::channel();
    let first = hold_showing_zero(first_released, first_tx);
    first_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the first holds it");
    let base = gate.queued();
    // The second queues for the lock before the search does.
    let (release_second, second_released) = std::sync::mpsc::channel();
    let (second_tx, second_rx) = std::sync::mpsc::channel();
    let second = hold_showing_zero(second_released, second_tx);
    until_queued(&gate, base + 1);
    // The first hands over half a limit after the search queued.
    let releaser = {
        let gate = gate.clone();
        std::thread::spawn(move || {
            until_queued(&gate, base + 2);
            std::thread::sleep(LIMIT / 2);
            drop(release_first);
        })
    };

    let (searched, took) = search_guarded(&s.engine, s.folder.0, "Message");
    assert_eq!(searched, timeout());
    within_bound(took);
    second_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the second took it after the first");
    drop(release_second);
    releaser.join().expect("releaser");
    first.join().expect("first");
    second.join().expect("second");
    assert!(gate.is_free());
}

#[test]
fn search_gives_up_for_each_of_two_queued_searches_from_its_own_start() {
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_without_a_count(&gate);
    let base = gate.queued();

    let first = {
        let engine = s.engine.clone();
        let folder = s.folder.0;
        std::thread::spawn(move || search_guarded(&engine, folder, "Message"))
    };
    // The second starts half a limit after the first queued, not after
    // its thread was spawned (#2467).
    until_queued(&gate, base + 1);
    std::thread::sleep(LIMIT / 2);
    let (second, second_took) = search_guarded(&s.engine, s.folder.0, "Message");
    let (first, first_took) = first.join().expect("first");
    assert_eq!(first, timeout());
    within_bound(first_took);
    assert_eq!(second, timeout());
    within_bound(second_took);
    assert_eq!(
        errors(&s.listener),
        vec![SyncErrorKind::Timeout, SyncErrorKind::Timeout],
        "one event per search"
    );
    drop(release);
    holder.join().expect("holder");
    assert!(gate.is_free());
}

#[test]
fn with_session_still_waits_for_the_lock_past_the_limit() {
    // A call nobody waits for on screen (a replay, a recovery) isn't
    // bounded: behind a holder that hears nothing it waits as before (#2386).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_without_a_count(&gate);
    // Started before the releaser's sleep can be, so the wait can't come
    // out shorter than that sleep (#2467).
    let started = Instant::now();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(LIMIT * 2);
        drop(release);
    });

    let done = s
        .engine
        .with_session(s.account, |_store, _session, _listener| {
            Box::pin(async { Ok(()) })
        });
    assert_eq!(done, Ok(()));
    assert!(started.elapsed() >= LIMIT * 2, "{:?}", started.elapsed());
    releaser.join().expect("releaser");
    holder.join().expect("holder");
    assert!(errors(&s.listener).is_empty());
}

/// Runs `call` on a thread of its own: its result and how long it took.
/// Fails the test if it takes longer than [`HUNG`].
fn guarded<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> (T, Duration) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let started = Instant::now();
        let result = call();
        let _ = tx.send((result, started.elapsed()));
    });
    rx.recv_timeout(HUNG)
        .expect("the call waited without limit behind the write lock")
}

/// What a call the user waits for must show behind a holder that hears
/// nothing: `Timeout` within the limit, one event, the lock never taken
/// and nobody counted as waiting (#2386).
fn assert_gave_up(
    s: &Synced,
    gate: &Arc<super::prefetch::AccountGate>,
    took: Duration,
    events: usize,
) {
    within_bound(took);
    assert_eq!(
        errors(&s.listener),
        vec![SyncErrorKind::Timeout; events],
        "events"
    );
    assert!(!gate.foreground_waiting(), "no longer counted as waiting");
    assert!(!gate.is_free(), "the holder still has it");
}

#[test]
fn sync_folder_gives_up_behind_a_holder_that_hears_nothing() {
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_without_a_count(&gate);
    let (engine, folder) = (s.engine.clone(), s.folder.0);
    let (synced_now, took) = guarded(move || engine.sync_folder(folder));
    assert_eq!(
        synced_now,
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::Timeout
        })
    );
    assert_gave_up(&s, &gate, took, 1);
    drop(release);
    holder.join().expect("holder");
    // It never took the lock after giving up.
    assert!(gate.is_free());
}

#[test]
fn the_background_check_still_waits_for_the_lock_past_the_limit() {
    // Nobody waits on screen for it: it waits as before (#2386 review).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_without_a_count(&gate);
    let started = Instant::now();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(LIMIT * 2);
        drop(release);
    });
    let engine = s.engine.clone();
    let (checked, _) = guarded(move || engine.background_sync(60));
    assert_eq!(checked, Ok(()));
    assert!(started.elapsed() >= LIMIT * 2, "{:?}", started.elapsed());
    releaser.join().expect("releaser");
    holder.join().expect("holder");
    assert!(errors(&s.listener).is_empty());
}

#[test]
fn refresh_folders_gives_up_behind_a_holder_that_hears_nothing() {
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_without_a_count(&gate);
    let (engine, account) = (s.engine.clone(), s.account.0);
    let (refreshed, took) = guarded(move || engine.refresh_folders(account));
    assert_eq!(
        refreshed,
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::Timeout
        })
    );
    assert_gave_up(&s, &gate, took, 1);
    drop(release);
    holder.join().expect("holder");
    assert!(gate.is_free());
}

#[test]
fn load_older_gives_up_behind_a_holder_that_hears_nothing() {
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_without_a_count(&gate);
    let (engine, folder) = (s.engine.clone(), s.folder.0);
    let (older, took) = guarded(move || engine.load_older(folder, 10));
    assert_eq!(
        older,
        Err(SyncFailure::Failed {
            kind: SyncErrorKind::Timeout
        })
    );
    assert_gave_up(&s, &gate, took, 1);
    drop(release);
    holder.join().expect("holder");
    assert!(gate.is_free());
}

#[test]
fn a_folder_change_gives_up_behind_a_holder_that_hears_nothing() {
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_without_a_count(&gate);
    let (engine, account) = (s.engine.clone(), s.account.0);
    let (created, took) = guarded(move || engine.create_folder(account, None, "Later".into()));
    assert!(
        matches!(
            created,
            Err(crate::sync::folder_admin::FolderFailure::Sync {
                kind: SyncErrorKind::Timeout
            })
        ),
        "{created:?}"
    );
    // The screen shows it itself: no event beside it (#490).
    assert_gave_up(&s, &gate, took, 0);
    drop(release);
    holder.join().expect("holder");
    assert!(gate.is_free());
    // Nothing was created on the server or here.
    let store = Store::open(&s.path).expect("store");
    assert!(!store
        .list_folders(s.account)
        .expect("folders")
        .iter()
        .any(|f| f.details.display_name.ends_with("Later")));
}

#[test]
fn sync_folder_waits_behind_a_holder_that_keeps_hearing() {
    // The count grows every fortieth of the limit for one and a half limits;
    // as for a search (#2467), the limit is [`SLOW_LIMIT`].
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    lengthen(&s.engine);
    let gate = s.engine.account_lock(s.account);
    let started = Instant::now();
    let (taken_tx, taken_rx) = std::sync::mpsc::channel();
    let holder = {
        let gate = gate.clone();
        std::thread::spawn(move || {
            let _held = gate.lock();
            let heard = Arc::new(std::sync::atomic::AtomicU64::new(0));
            gate.show_heard(heard.clone());
            let _ = taken_tx.send(());
            for _ in 0..60 {
                std::thread::sleep(TRICKLE_EVERY);
                heard.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        })
    };
    taken_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the holder took the lock");
    let (engine, folder) = (s.engine.clone(), s.folder.0);
    let (synced_now, took) = guarded(move || engine.sync_folder(folder));
    assert!(synced_now.is_ok(), "{synced_now:?} after {took:?}");
    waited_past_the_limit(started);
    holder.join().expect("holder");
    assert!(errors(&s.listener).is_empty());
}

/// A move of `s`'s account to another incoming port, planned.
fn planned_move(s: &Synced) -> mailcrane_core::account::stored::ServerMove {
    let secrets = crate::secrets::secret_store_at(&s.path).expect("secrets");
    let store = Store::open(&s.path).expect("store");
    let server = |port: u16, security| mailcrane_core::account::setup::ServerConfig {
        host: "localhost".into(),
        port: u32::from(port),
        security,
    };
    mailcrane_core::account::stored::plan_server_move(
        &store,
        secrets.as_ref(),
        s.account,
        server(
            s.imap.addr().port().wrapping_add(1),
            mailcrane_core::account::setup::Security::Tls,
        ),
        server(587, mailcrane_core::account::setup::Security::StartTls),
        None,
    )
    .expect("planned")
    .expect("a change")
}

#[test]
fn a_server_move_gives_up_behind_a_holder_that_hears_nothing() {
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let store = Store::open(&s.path).expect("store");
    let planned = planned_move(&s);
    let before = store
        .get_account(s.account)
        .expect("read")
        .expect("row")
        .details
        .imap_port;
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_without_a_count(&gate);
    let (engine, account) = (s.engine.clone(), s.account);
    let (moved, took) = guarded(move || {
        engine.apply_server_move(
            crate::secrets::secret_store_at(&engine.db_path)
                .expect("secrets")
                .as_ref(),
            account,
            &planned,
        )
    });
    assert_eq!(
        moved,
        Err(crate::account::AddAccountError::Timeout {
            server: mailcrane_core::account::setup::Protocol::Imap.into()
        })
    );
    assert_gave_up(&s, &gate, took, 0);
    // Nothing was saved, and the pooled connection wasn't closed.
    assert_eq!(
        store
            .get_account(s.account)
            .expect("read")
            .expect("row")
            .details
            .imap_port,
        before
    );
    drop(release);
    holder.join().expect("holder");
    assert!(gate.is_free());
}

/// A synced JMAP account with one message; `hold` stalls the second sync's
/// `Email/changes` when given.
fn jmap_synced(
    runtime: &tokio::runtime::Runtime,
    hold: Option<Hold>,
) -> (
    SecretStoreLease,
    Arc<SyncEngine>,
    Arc<Collect>,
    AccountId,
    i64,
    tempfile::TempDir,
) {
    let server = runtime.block_on(async {
        let mut builder = FakeJmap::builder()
            .user("ana@example.org", "pw")
            .email(FakeEmail {
                id: "m1".into(),
                mailbox_id: "mb-inbox".into(),
                received_at: "2026-11-21T08:00:00Z".into(),
                subject: "Hello".into(),
                from: "bob@example.net".into(),
                seen: false,
                raw: "From: bob@example.net\r\nSubject: Hello\r\n\r\nBody\r\n".into(),
            });
        if let Some(hold) = hold {
            builder = builder.fault(Fault::HoldOnce {
                text: "Email/changes".into(),
                hold,
            });
        }
        builder.start().await.expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (lease, engine, _path, account) = jmap_engine_with(&dir, &server, listener.clone());
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    assert_eq!(engine.sync_folder(inbox), Ok(1));
    shorten(&engine);
    listener.0.lock().expect("events").clear();
    // The server lives as long as the engine's test: leak it with the dir.
    std::mem::forget(server);
    (lease, engine, listener, account, inbox, dir)
}

#[test]
fn a_jmap_sync_gives_up_behind_a_holder_that_hears_nothing() {
    let runtime = runtime_for_fakes();
    let (_lease, engine, listener, account, inbox, _dir) = jmap_synced(&runtime, None);
    let gate = engine.account_lock(account);
    let (release, holder) = hold_without_a_count(&gate);
    let sync_engine = engine.clone();
    let (synced_now, took) = guarded(move || sync_engine.sync_folder(inbox));
    assert_eq!(synced_now, timeout().map(|()| 0));
    within_bound(took);
    assert_eq!(errors(&listener), vec![SyncErrorKind::Timeout]);
    assert!(!gate.foreground_waiting());
    assert!(!gate.is_free());
    drop(release);
    holder.join().expect("holder");
    assert!(gate.is_free());
}

#[test]
fn a_jmap_sync_gets_no_silence_limit_once_it_has_the_lock() {
    // The server stalls past the limit after the lock was taken: a sync
    // never had a silence limit, and the bound on the lock's wait adds none
    // (#2386).
    let runtime = runtime_for_fakes();
    let hold = Hold::new();
    let (_lease, engine, listener, account, inbox, _dir) =
        jmap_synced(&runtime, Some(hold.clone()));
    let gate = engine.account_lock(account);
    let sync = {
        let engine = engine.clone();
        std::thread::spawn(move || engine.sync_folder(inbox))
    };
    until_reached(&runtime, &hold);
    until_held_by_a_connection(&gate);
    std::thread::sleep(LIMIT * 3);
    hold.release();
    assert!(sync.join().expect("sync").is_ok());
    assert!(errors(&listener).is_empty());
    assert!(gate.is_free());
}

#[test]
fn bounded_wait_keeps_its_place_ahead_of_a_waiter_queued_after_it() {
    // tokio's lock is first come, first served: a bounded wait that only
    // polled would lose the hand-over to a waiter queued after it.
    let gate = Arc::new(super::prefetch::AccountGate::default());
    let (release, holder) = hold_without_a_count(&gate);
    // Each waiter starts once the one before it is in the lock's queue, not
    // after a sleep (#2467, #2470); see [`until_queued`].
    let order = Arc::new(Mutex::new(Vec::new()));
    let bounded = {
        let gate = gate.clone();
        let order = order.clone();
        std::thread::spawn(move || {
            let runtime = runtime().expect("runtime");
            let mut deadline = Deadline::start(Duration::from_secs(30));
            let guard = gate.lock_within(&runtime, &mut deadline, || None);
            order.lock().expect("order").push("bounded");
            assert!(guard.is_some(), "the bounded wait gave up");
            std::thread::sleep(Duration::from_millis(50));
        })
    };
    until_queued(&gate, 1);
    let other = {
        let gate = gate.clone();
        let order = order.clone();
        std::thread::spawn(move || {
            let _held = gate.lock();
            order.lock().expect("order").push("other");
        })
    };
    until_queued(&gate, 2);
    drop(release);
    holder.join().expect("holder");
    bounded.join().expect("bounded");
    other.join().expect("other");
    assert_eq!(*order.lock().expect("order"), vec!["bounded", "other"]);
}

#[test]
fn jmap_search_gives_up_behind_a_sync_whose_server_went_silent() {
    let runtime = runtime_for_fakes();
    let hold = Hold::new();
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .email(FakeEmail {
                id: "m1".into(),
                mailbox_id: "mb-inbox".into(),
                received_at: "2026-11-21T08:00:00Z".into(),
                subject: "Hello".into(),
                from: "bob@example.net".into(),
                seen: false,
                raw: "From: bob@example.net\r\nSubject: Hello\r\n\r\nBody\r\n".into(),
            })
            // Only a sync after the first asks for changes.
            .fault(Fault::HoldOnce {
                text: "Email/changes".into(),
                hold: hold.clone(),
            })
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, _path, account) = jmap_engine_with(&dir, &server, listener.clone());
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    assert_eq!(engine.sync_folder(inbox), Ok(1));
    shorten(&engine);
    listener.0.lock().expect("events").clear();
    let gate = engine.account_lock(account);
    let sync = {
        let engine = engine.clone();
        std::thread::spawn(move || engine.sync_folder(inbox))
    };
    until_reached(&runtime, &hold);
    // The JMAP sync shows its count too.
    until_held_by_a_connection(&gate);

    let (searched, took) = search_guarded(&engine, inbox, "needle");
    assert_eq!(searched, timeout());
    within_bound(took);
    assert_eq!(errors(&listener), vec![SyncErrorKind::Timeout], "once");
    assert!(!gate.foreground_waiting());
    assert!(!gate.is_free());
    hold.release();
    assert!(sync.join().expect("sync").is_ok());
    assert!(gate.is_free());
}

#[test]
fn jmap_search_waits_behind_a_holder_that_keeps_hearing_from_its_server() {
    // The holder's count grows every fortieth of the limit for one and a
    // half limits, as a JMAP sync's does while its answers arrive. The
    // limit is [`SLOW_LIMIT`]: holder and search stall together with the
    // test process, and only a stall of 7.8 s, not 0.9 s, passes for
    // silence (#2467).
    let runtime = runtime_for_fakes();
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .email(FakeEmail {
                id: "m1".into(),
                mailbox_id: "mb-inbox".into(),
                received_at: "2026-11-21T08:00:00Z".into(),
                subject: "Hello needle".into(),
                from: "bob@example.net".into(),
                seen: false,
                raw: "From: bob@example.net\r\nSubject: Hello needle\r\n\r\nBody\r\n".into(),
            })
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, _path, account) = jmap_engine_with(&dir, &server, listener.clone());
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    assert_eq!(engine.sync_folder(inbox), Ok(1));
    lengthen(&engine);
    listener.0.lock().expect("events").clear();
    let gate = engine.account_lock(account);
    // Timed from before the holder starts, so all its 60 pauses fall inside.
    let started = Instant::now();
    let (taken_tx, taken_rx) = std::sync::mpsc::channel();
    let holder = {
        let gate = gate.clone();
        std::thread::spawn(move || {
            let _held = gate.lock();
            let heard = Arc::new(std::sync::atomic::AtomicU64::new(0));
            gate.show_heard(heard.clone());
            let _ = taken_tx.send(());
            for _ in 0..60 {
                std::thread::sleep(TRICKLE_EVERY);
                heard.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        })
    };
    taken_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the holder took the lock");

    let (searched, took) = search_guarded(&engine, inbox, "needle");
    assert_eq!(searched, Ok(()), "after {took:?}");
    waited_past_the_limit(started);
    holder.join().expect("holder");
    assert!(errors(&listener).is_empty());
}

#[test]
fn search_gives_up_behind_a_silent_holder_while_another_call_uses_the_pooled_connection() {
    // The pooled connection's bytes are another call's, one that holds no
    // write lock: they don't count as the holder's (#2363 review).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let trickle = twin(
        &runtime,
        &s.imap,
        Fault::TrickleOnce {
            text: "SELECT".into(),
            chunk: 16,
            every: LIMIT / 5,
        },
    );
    s.move_to(&trickle);
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_without_a_count(&gate);
    let before = s.engine.pool.holder_heard(s.account);
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let other = {
        let engine = s.engine.clone();
        let path = s.path.clone();
        let account = s.account;
        std::thread::spawn(move || {
            let store = Store::open(&path).expect("store");
            let cert = engine.extra_root_cert();
            let login = || imap_login(&store, account, cert.as_deref());
            engine
                .pool
                .run(account, login, Retry::Idempotent, &(), |session, ()| {
                    let _ = started_tx.send(());
                    Box::pin(async move {
                        session
                            .select("INBOX")
                            .await
                            .map(|_| ())
                            .map_err(CoreSyncError::from)
                    })
                })
                .is_ok()
        })
    };
    started_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the other call has the pooled connection");
    // The search starts while the other call hears its server, not after a
    // stall of the runner let its trickle end. A stall only delays the
    // give-up, so the limit stays [`LIMIT`] (#2467).
    until_heard_by_the_pool(&s.engine, s.account, before);

    let (searched, took) = search_guarded(&s.engine, s.folder.0, "Message");
    assert_eq!(searched, timeout());
    within_bound(took);
    drop(release);
    holder.join().expect("holder");
    assert!(other.join().expect("other"));
}

#[test]
fn jmap_search_gives_up_behind_a_background_download_whose_server_went_silent() {
    // The download shows its own requests' bytes (#2363 review): here none
    // arrive, so the search gives up; bytes that keep arriving would keep
    // it waiting, as for a JMAP sync.
    let runtime = runtime_for_fakes();
    let hold = Hold::new();
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .email(FakeEmail {
                id: "m1".into(),
                mailbox_id: "mb-inbox".into(),
                received_at: "2026-11-21T08:00:00Z".into(),
                subject: "Hello needle".into(),
                from: "bob@example.net".into(),
                seen: false,
                raw: "From: bob@example.net\r\nSubject: Hello needle\r\n\r\nBody\r\n".into(),
            })
            .fault(Fault::HoldOnce {
                text: "/download/".into(),
                hold: hold.clone(),
            })
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let listener = Arc::new(Collect::default());
    let (_lease, engine, _path, account) = jmap_engine_with(&dir, &server, listener.clone());
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    shorten(&engine);
    // The fake's dates are fixed; don't let the age limit depend on today.
    engine
        .prefetch
        .set_limits(mailcrane_core::sync::prefetch::PrefetchLimits {
            max_age_secs: i64::MAX,
            ..mailcrane_core::sync::prefetch::PrefetchLimits::default()
        });
    engine.set_device_conditions(on_wifi());
    assert_eq!(engine.sync_folder(inbox), Ok(1));
    until_reached(&runtime, &hold);
    let gate = engine.account_lock(account);
    until_held_by_a_connection(&gate);
    listener.0.lock().expect("events").clear();

    let (searched, took) = search_guarded(&engine, inbox, "needle");
    assert_eq!(searched, timeout());
    within_bound(took);
    assert_eq!(errors(&listener), vec![SyncErrorKind::Timeout], "once");
    hold.release();
}

#[test]
fn search_waits_behind_a_search_still_receiving_its_answer() {
    // The first search's SEARCH answer arrives a byte at a time, every
    // twenty-fifth of the limit, for longer than the limit: the second,
    // queued behind it for the write lock, counts those bytes and waits
    // (#2363 review). The limit is [`SLOW_LIMIT`] and the second starts
    // once the pool shows the first hearing its server (#2467).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    lengthen(&s.engine);
    // `* SEARCH 1 2` and the tagged `OK`, over 40 bytes: some 13 s.
    let trickle = twin(
        &runtime,
        &s.imap,
        Fault::TrickleOnce {
            text: "SEARCH".into(),
            chunk: 1,
            every: SLOW_LIMIT / 25,
        },
    );
    s.move_to(&trickle);
    let gate = s.engine.account_lock(s.account);
    let before = s.engine.pool.holder_heard(s.account);
    let first = {
        let engine = s.engine.clone();
        let folder = s.folder.0;
        std::thread::spawn(move || search_guarded(&engine, folder, "Message"))
    };
    let until = Instant::now() + Duration::from_secs(60);
    while gate.is_free() {
        assert!(
            Instant::now() < until,
            "the first search never took the lock"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    until_heard_by_the_pool(&s.engine, s.account, before);

    let (second, took) = search_guarded(&s.engine, s.folder.0, "Message");
    let (first, first_took) = first.join().expect("first");
    assert_eq!(first, Ok(()), "the first, after {first_took:?}");
    assert!(first_took > SLOW_LIMIT, "it trickled: {first_took:?}");
    assert_eq!(second, Ok(()), "the second, after {took:?}");
    assert!(errors(&s.listener).is_empty());
}

#[test]
fn search_gets_the_whole_limit_for_its_own_server_after_the_lock() {
    // The lock is handed over with little of the limit left; the search's
    // own server then takes longer than that to log it in, though well
    // within the limit. The hand-over isn't the server's silence: the
    // search starts its limit again and succeeds (#2363 review). The hand-
    // over and the login's answer are timed from signals, with seconds of
    // margin under [`SLOW_LIMIT`], not 0.57 s (#2467).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let limit = SLOW_LIMIT;
    lengthen(&s.engine);
    let hold = Hold::new();
    let held = twin(
        &runtime,
        &s.imap,
        // Over TLS the fake offers `AUTH=PLAIN`, so the login is this.
        Fault::HoldOnce {
            text: "AUTHENTICATE".into(),
            hold: hold.clone(),
        },
    );
    s.move_to(&held);
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_without_a_count(&gate);
    // The login answers five eighths of the limit after it's sent: longer
    // than what is left at the hand-over, 3 s within a whole limit
    // (released anyway if it never is, so a failing search fails the
    // asserts below).
    let answer = {
        let hold = hold.clone();
        std::thread::spawn(move || {
            let reached = runtime_for_fakes().block_on(async {
                tokio::time::timeout(Duration::from_secs(30), hold.reached())
                    .await
                    .is_ok()
            });
            std::thread::sleep(limit * 5 / 8);
            hold.release();
            reached
        })
    };

    let started = Instant::now();
    let search = {
        let engine = s.engine.clone();
        let folder = s.folder.0;
        std::thread::spawn(move || search_guarded(&engine, folder, "Message"))
    };
    // Handed over half the limit after the search started waiting for the
    // lock, so with at most half of it left: a stall of 4 s, not 0.57 s,
    // would make it give up before.
    let until = Instant::now() + Duration::from_secs(60);
    while !gate.foreground_waiting() {
        assert!(Instant::now() < until, "the search never queued");
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(limit / 2);
    drop(release);
    holder.join().expect("holder");
    let (searched, took) = search.join().expect("search");
    let reached = answer.join().expect("answer");
    assert_eq!(searched, Ok(()), "after {took:?}");
    assert!(reached, "the search logged in on its own server");
    assert!(
        started.elapsed() > limit,
        "it ran past the first limit: {:?}",
        started.elapsed()
    );
    assert!(errors(&s.listener).is_empty());
}

/// Holds `gate` showing that it is busy with no count (connecting, Sieve,
/// local rules), until the sender is dropped (#2386 review).
fn hold_busy(
    gate: &Arc<super::prefetch::AccountGate>,
) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let (release, released) = std::sync::mpsc::channel::<()>();
    let (taken_tx, taken_rx) = std::sync::mpsc::channel();
    let holder = {
        let gate = gate.clone();
        std::thread::spawn(move || {
            let _held = gate.lock();
            gate.show_busy();
            let _ = taken_tx.send(());
            let _ = released.recv();
        })
    };
    taken_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the holder took the lock");
    (release, holder)
}

#[test]
fn a_holder_busy_with_no_count_is_not_silent() {
    // Connecting and logging in, Sieve and the local work after the server's
    // part show no count, but they are work, not a silent server: a refresh
    // queued behind them waits past the limit (#2386 review).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_busy(&gate);
    let started = Instant::now();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(LIMIT * 3);
        drop(release);
    });
    let engine = s.engine.clone();
    let folder = s.folder.0;
    let (synced_now, _) = guarded(move || engine.sync_folder(folder));
    assert_eq!(synced_now, Ok(0));
    assert!(started.elapsed() >= LIMIT * 3, "{:?}", started.elapsed());
    releaser.join().expect("releaser");
    holder.join().expect("holder");
    assert!(errors(&s.listener).is_empty());
}

#[test]
fn the_background_entries_wait_for_the_lock_past_the_limit() {
    // The folder worker and the sign-in catch-up: no user waits, so no
    // Timeout banner (#2386 review).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    for refresh in [false, true] {
        let gate = s.engine.account_lock(s.account);
        let (release, holder) = hold_without_a_count(&gate);
        let started = Instant::now();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(LIMIT * 2);
            drop(release);
        });
        let (engine, folder, account) = (s.engine.clone(), s.folder.0, s.account.0);
        let (done, _) = guarded(move || {
            if refresh {
                engine.refresh_folders_in_background(account).map(|_| ())
            } else {
                engine.sync_folder_in_background(folder).map(|_| ())
            }
        });
        assert_eq!(done, Ok(()), "refresh: {refresh}");
        assert!(started.elapsed() >= LIMIT * 2, "{:?}", started.elapsed());
        releaser.join().expect("releaser");
        holder.join().expect("holder");
    }
    assert!(errors(&s.listener).is_empty());
}

#[test]
fn a_server_move_behind_a_stuck_live_thread_waits_and_live_updates_come_back() {
    // A live thread that ignores its stop holds the lock and keeps the
    // entry marked as stopping, which a later start would not get past:
    // a save that gave up would leave live updates off. The save waits
    // instead (#2386 review).
    let runtime = runtime_for_fakes();
    let s = synced(&runtime, 2);
    let planned = planned_move(&s);
    let account = s.account.0;
    let (release_thread, thread_released) = std::sync::mpsc::channel::<()>();
    let (done_tx, done) = std::sync::mpsc::channel();
    let (stop, _signal) = live_stop();
    let thread = std::thread::spawn(move || {
        let _ = thread_released.recv();
        let _ = done_tx.send(());
    });
    s.engine.live.lock().expect("lock").insert(
        account,
        LiveThread {
            stop,
            done,
            thread,
            stopping: false,
        },
    );
    let gate = s.engine.account_lock(s.account);
    let (release, holder) = hold_without_a_count(&gate);
    let started = Instant::now();
    let releaser = std::thread::spawn(move || {
        // After the stop gave up on the thread, and past the limit.
        std::thread::sleep(Duration::from_secs(5));
        drop(release);
        let _ = release_thread.send(());
    });
    let engine = s.engine.clone();
    let (moved, _) = guarded(move || {
        engine.apply_server_move(
            crate::secrets::secret_store_at(&engine.db_path)
                .expect("secrets")
                .as_ref(),
            AccountId(account),
            &planned,
        )
    });
    assert!(
        !matches!(moved, Err(crate::account::AddAccountError::Timeout { .. })),
        "{moved:?}"
    );
    assert!(started.elapsed() >= Duration::from_secs(5), "waited");
    releaser.join().expect("releaser");
    holder.join().expect("holder");
    // Started again: the entry is live and no longer stopping.
    assert!(s
        .engine
        .live
        .lock()
        .expect("lock")
        .get(&account)
        .is_some_and(|running| !running.stopping));
    s.engine.stop_live_updates(account);
}
