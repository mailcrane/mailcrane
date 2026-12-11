//! #614: a job that swallows an error leaving its connection in an unknown
//! state (as replay does, deferring the action) still returns `Ok`; the pool
//! must not hand that connection to the next job.

use super::pool::{PoolError, Retry};
use super::prefetch_tests::{imap_engine, raws, runtime_for_fakes};
use super::*;
use mailcrane_testkit::{FakeImap, Fault};

fn fake_with(runtime: &tokio::runtime::Runtime, fault: Fault) -> FakeImap {
    runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(3))
            .fault(fault)
            .start()
            .await
            .expect("fake imap")
    })
}

/// Runs a job whose `NOOP` fails, swallows the error and returns `Ok`, then
/// a second job; returns what the first job saw and the second's result.
fn swallow_then_reuse(fault: Fault) -> (Option<ImapError>, Result<(), PoolError>, usize, bool) {
    let runtime = runtime_for_fakes();
    let imap = fake_with(&runtime, fault);
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, folder) = imap_engine(&dir, &imap);
    let store = Store::open(&path).expect("store");
    let account = store
        .get_folder(folder)
        .expect("read")
        .expect("folder")
        .details
        .account_id;
    let cert = engine.extra_root_cert();
    let login = || imap_login(&store, account, cert.as_deref());

    let seen = std::sync::Mutex::new(None);
    let first: Result<(), PoolError> =
        engine
            .pool
            .run(account, login, Retry::Never, &seen, |session, seen| {
                Box::pin(async move {
                    // Swallowed, as replay defers an action on a transient error.
                    if let Err(error) = session.noop().await {
                        *seen.lock().expect("lock") = Some(error);
                    }
                    Ok(())
                })
            });
    assert!(first.is_ok());
    let kept = engine.pool.is_open(account);
    let opened = engine.pool.opened(account);

    let second: Result<(), PoolError> =
        engine
            .pool
            .run(account, login, Retry::Never, &(), |session, ()| {
                Box::pin(async move {
                    session.noop().await?;
                    Ok(())
                })
            });
    let reopened = engine.pool.opened(account) - opened;
    let seen = seen.lock().expect("lock").take();
    (seen, second, reopened, kept)
}

#[test]
fn a_connection_dropped_under_a_job_that_returned_ok_is_not_reused() {
    let (seen, second, reopened, kept) =
        swallow_then_reuse(Fault::DropAfterCommandOnce("NOOP".into()));
    assert!(
        matches!(seen, Some(ImapError::ConnectionClosed)),
        "{seen:?}"
    );
    assert!(!kept, "the dead connection left the pool");
    assert!(second.is_ok(), "the next job works: {second:?}");
    assert_eq!(reopened, 1, "on a new connection");
}

#[test]
fn a_connection_that_got_garbage_under_a_job_that_returned_ok_is_not_reused() {
    let (seen, second, reopened, kept) =
        swallow_then_reuse(Fault::MalformedReplyOnce("NOOP".into()));
    assert!(matches!(seen, Some(ImapError::Protocol)), "{seen:?}");
    assert!(!kept, "the confused connection left the pool");
    assert!(second.is_ok(), "the next job works: {second:?}");
    assert_eq!(reopened, 1, "on a new connection");
}
