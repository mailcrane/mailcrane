//! #640: through the FFI, an action offered with Undo isn't sent by a
//! refresh or a replay during the Undo window, so Undo still works. Against
//! the testkit's fake IMAP.

use super::prefetch_tests::{imap_engine, raws, runtime_for_fakes};
use super::*;
use crate::actions::MessageAction;
use mailcrane_testkit::FakeImap;

/// The engine clock the Undo-hold tests set (#1389): a whole second, after
/// any real wall time, so a replay path still reading the wall clock sees
/// nothing due and fails the "after the window" checks loudly.
const T0: i64 = 4_102_444_800_000;

/// An engine on a fake IMAP server with 3 messages in INBOX, synced and with
/// its folders known, its clock set to [`T0`].
struct Hold {
    runtime: tokio::runtime::Runtime,
    imap: FakeImap,
    _dir: tempfile::TempDir,
    engine: Arc<SyncEngine>,
    path: String,
    inbox: FolderId,
    account: AccountId,
    /// Last, so the store stays this test's until the engine is gone (#1927).
    _lease: crate::secrets::SecretStoreLease,
}

impl Hold {
    fn start() -> Self {
        let runtime = runtime_for_fakes();
        let imap = runtime.block_on(async {
            FakeImap::builder()
                .user("alice@example.org", "pw")
                .folder("INBOX", raws(3))
                .folder("Trash", Vec::new())
                .start()
                .await
                .expect("fake imap")
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let (lease, engine, path, inbox) = imap_engine(&dir, &imap);
        engine.set_clock_ms(Some(T0));
        assert_eq!(engine.sync_folder(inbox.0), Ok(3));
        let account = Store::open(&path)
            .expect("store")
            .get_folder(inbox)
            .expect("read")
            .expect("folder")
            .details
            .account_id;
        engine.refresh_folders(account.0).expect("folders");
        Self {
            runtime,
            imap,
            _dir: dir,
            engine,
            path,
            inbox,
            account,
            _lease: lease,
        }
    }

    /// The INBOX messages, newest first.
    fn messages(&self) -> Vec<mailcrane_store::MessageHeader> {
        Store::open(&self.path)
            .expect("store")
            .list_messages(self.inbox, 10, 0)
            .expect("list")
    }

    fn on_server(&self, uid: u32) -> bool {
        self.runtime
            .block_on(self.imap.mailbox().messages("INBOX"))
            .iter()
            .any(|m| m.uid == uid)
    }
}

#[test]
fn a_refresh_in_the_undo_window_sends_nothing_and_undo_works() {
    let hold = Hold::start();
    let (engine, account) = (&hold.engine, hold.account);
    let newest = hold.messages().remove(0);

    let queued = engine
        .apply_undoable_action(vec![newest.id.0], MessageAction::Delete)
        .expect("applies");
    assert_eq!(queued, Some(account.0));
    // A pull-to-refresh replays due actions first, and a replay runs too
    // (as the live session's sync or a send would): the delete waits,
    // however long the refresh took on the wall clock (#1389).
    assert!(engine.sync_folder(hold.inbox.0).is_ok());
    assert_eq!(engine.replay_actions(account.0), Ok(1), "still waiting");
    assert!(hold.on_server(newest.details.uid), "not sent in the window");

    assert_eq!(engine.undo_action(newest.id.0), Ok(true));
    assert!(hold.on_server(newest.details.uid));
}

/// #1389: the replay measures the hold on the engine's clock, not the wall
/// clock: held a second before [`UNDO_HOLD_MS`] has passed, sent a second
/// after.
#[test]
fn the_replay_measures_the_hold_on_the_engine_clock() {
    use mailcrane_core::actions::UNDO_HOLD_MS;
    let hold = Hold::start();
    let (engine, account) = (&hold.engine, hold.account);
    let second = hold.messages().remove(1);

    engine
        .apply_undoable_action(vec![second.id.0], MessageAction::Delete)
        .expect("applies")
        .expect("queued");
    engine.set_clock_ms(Some(T0 + UNDO_HOLD_MS - 1_000));
    assert_eq!(engine.replay_actions(account.0), Ok(1), "still held");
    assert!(hold.on_server(second.details.uid), "not sent in the window");

    engine.set_clock_ms(Some(T0 + UNDO_HOLD_MS + 1_000));
    assert_eq!(engine.replay_actions(account.0), Ok(0), "sent once due");
    assert!(!hold.on_server(second.details.uid), "deleted on the server");
}

/// #1389: a clock set back to `None` reads the wall clock again.
#[test]
fn an_unset_clock_is_the_wall_clock() {
    let engine = SyncEngine::new(
        String::from(":memory:"),
        Arc::new(super::tests::Collect::default()),
    );
    engine.set_clock_ms(Some(T0));
    assert_eq!((engine.now_ms(), engine.now()), (T0, T0 / 1_000));
    engine.set_clock_ms(None);
    let wall = crate::actions::now();
    assert!(engine.now() < T0 / 1_000);
    assert!((engine.now() - wall).abs() <= 1, "the wall clock");
}

/// #644 review: in a local-only account (Load test mail, #289), a replay in
/// the Undo window completes only the actions that are due, so Undo still
/// works; `next_action_due` says when the held one is due.
/// Needs `load_test_mail`, so it runs with `debug-fixtures`, as CI's
/// `cargo test -p mailcrane-ffi --features debug-fixtures --lib` does, with no name
/// filter (#1724).
#[cfg(feature = "debug-fixtures")]
#[test]
fn a_local_account_keeps_a_held_action_until_its_window_ends() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("l.db").to_string_lossy().into_owned();
    let files = (1..=2)
        .map(|n| crate::fixtures::FixtureFile {
            path: format!("m{n}.eml"),
            bytes: format!("Subject: Local {n}\r\n\r\nBody {n}\r\n").into_bytes(),
        })
        .collect();
    let report = crate::fixtures::load_test_mail(db.clone(), files).expect("loads");
    let engine = SyncEngine::new(db.clone(), Arc::new(super::tests::Collect::default()));
    // The hold is measured on this clock, not the runner's (#1389).
    engine.set_clock_ms(Some(T0));
    let ids: Vec<i64> = Store::open(&db)
        .expect("store")
        .list_messages(FolderId(report.inbox_folder_id), 10, 0)
        .expect("list")
        .iter()
        .map(|m| m.id.0)
        .collect();
    assert_eq!(ids.len(), 2);

    let account = engine
        .apply_undoable_action(vec![ids[0]], MessageAction::Flag)
        .expect("applies")
        .expect("queued");
    // Another action, without Undo, replays at once: the held one stays.
    engine
        .apply_action(vec![ids[1]], MessageAction::MarkRead)
        .expect("marks read");
    assert_eq!(
        engine.replay_actions(account),
        Ok(1),
        "the held one is left"
    );
    let due = engine
        .next_action_due(account)
        .expect("due")
        .expect("one queued");
    assert!(due > engine.now(), "due after the window");
    assert_eq!(engine.undo_action(ids[0]), Ok(true));
    assert_eq!(engine.next_action_due(account), Ok(None));
}
