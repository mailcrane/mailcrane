//! #1918 end to end: a JMAP snooze made from the Snoozed mailbox, woken on
//! the device, comes back to the Inbox on the server through the ordinary
//! action replay, against the fake JMAP server.

use super::prefetch_tests::runtime_for_fakes;
use super::push_tests::jmap_engine;
use super::stack_tests::on_small_stack;
use super::*;
use mailcrane_core::events::{CoreEvent, EventListener};
use mailcrane_core::snooze::{snooze, wake_due};
use mailcrane_store::FolderId;
use mailcrane_testkit::{FakeEmail, FakeJmap};

const WAKE: i64 = 1_795_600_000;

struct Quiet;

impl EventListener for Quiet {
    fn on_event(&self, _: CoreEvent) {}
}

#[test]
fn a_jmap_wake_from_snoozed_moves_it_back_to_the_inbox_on_the_server() {
    let runtime = runtime_for_fakes();
    let server = runtime.block_on(async {
        FakeJmap::builder()
            .user("ana@example.org", "pw")
            .mailbox("mb-inbox", "Inbox", Some("inbox"), None)
            .mailbox("mb-snoozed", "Snoozed", None, None)
            .email(FakeEmail {
                id: "m1".into(),
                mailbox_id: "mb-snoozed".into(),
                received_at: "2026-11-25T08:00:00Z".into(),
                subject: "Lunch".into(),
                from: "bob@example.net".into(),
                seen: true,
                raw: "From: bob@example.net\r\nSubject: Lunch\r\n\
                      Message-ID: <lunch@example.net>\r\n\r\nHello\r\n"
                    .into(),
            })
            .start()
            .await
            .expect("fake jmap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, account) = jmap_engine(&dir, &server);
    let inbox = engine
        .refresh_folders(account.0)
        .expect("folders")
        .expect("an inbox");
    let store = Store::open(&path).expect("store");
    let snoozed = store
        .list_folders(account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.display_name == "Snoozed")
        .map(|f| f.id)
        .expect("Snoozed");
    drop(store);
    assert!(on_small_stack(|| engine.sync_folder(snoozed.0)).is_ok());

    let store = Store::open(&path).expect("store");
    let parked = store.list_messages(snoozed, 10, 0).expect("list");
    assert_eq!(parked.len(), 1);
    snooze(&store, &[parked[0].id], WAKE, &Quiet).expect("snooze");
    assert_eq!(wake_due(&store, WAKE, &Quiet).expect("wake").len(), 1);
    assert!(store.list_snoozes(None).expect("snoozes").is_empty());
    drop(store);

    assert!(engine.replay_actions(account.0).is_ok());
    assert_eq!(
        server.email_mailboxes("m1").expect("on the server"),
        ["mb-inbox"]
    );
    assert!(!server
        .email_keywords("m1")
        .expect("on the server")
        .iter()
        .any(|k| k == "$seen"));

    assert!(on_small_stack(|| engine.sync_folder(inbox)).is_ok());
    assert!(on_small_stack(|| engine.sync_folder(snoozed.0)).is_ok());
    let store = Store::open(&path).expect("store");
    let back = store.list_messages(FolderId(inbox), 10, 0).expect("list");
    assert_eq!(back.len(), 1, "one copy: {back:?}");
    assert_eq!(back[0].details.subject, "Lunch");
    assert!(!back[0].details.flags.seen, "unread");
    assert!(store
        .list_messages(snoozed, 10, 0)
        .expect("list")
        .is_empty());
    drop(store);
    assert_eq!(engine.snooze_info(back[0].id.0), Ok(None));
}
