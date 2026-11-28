//! #640: through the FFI, an action offered with Undo isn't sent by a
//! refresh or a replay during the Undo window, so Undo still works. Against
//! the testkit's fake IMAP.

use super::prefetch_tests::{imap_engine, raws, runtime_for_fakes};
use super::*;
use crate::actions::MessageAction;
use mailcrane_testkit::FakeImap;

#[test]
fn a_refresh_in_the_undo_window_sends_nothing_and_undo_works() {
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
    let (engine, path, inbox) = imap_engine(&dir, &imap);
    assert_eq!(engine.sync_folder(inbox.0), Ok(3));
    let account = Store::open(&path)
        .expect("store")
        .get_folder(inbox)
        .expect("read")
        .expect("folder")
        .details
        .account_id;
    engine.refresh_folders(account.0).expect("folders");
    let newest = Store::open(&path)
        .expect("store")
        .list_messages(inbox, 1, 0)
        .expect("list")
        .remove(0);
    let on_server = |uid: u32| {
        runtime
            .block_on(imap.mailbox().messages("INBOX"))
            .iter()
            .any(|m| m.uid == uid)
    };

    let queued = engine
        .apply_undoable_action(vec![newest.id.0], MessageAction::Delete)
        .expect("applies");
    assert_eq!(queued, Some(account.0));
    // A pull-to-refresh replays due actions first, and a replay runs too
    // (as the live session's sync or a send would): the delete waits.
    assert!(engine.sync_folder(inbox.0).is_ok());
    assert_eq!(engine.replay_actions(account.0), Ok(1), "still waiting");
    assert!(on_server(newest.details.uid), "not sent in the window");

    assert_eq!(engine.undo_action(newest.id.0), Ok(true));
    assert!(on_server(newest.details.uid));
}

/// #644 review: in a local-only account (Load test mail, #289), a replay in
/// the Undo window completes only the actions that are due, so Undo still
/// works; `next_action_due` says when the held one is due.
/// Needs `load_test_mail`, so it runs with `debug-fixtures`, as CI's
/// `cargo test -p mailcrane-ffi --features debug-fixtures` does.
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
    assert!(due > crate::actions::now(), "due after the window");
    assert_eq!(engine.undo_action(ids[0]), Ok(true));
    assert_eq!(engine.next_action_due(account), Ok(None));
}
