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
