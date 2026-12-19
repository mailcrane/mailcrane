//! #1996: a Sent copy appended by a folder sync's local changes whose
//! record failed on every try is remembered, as the action replay's are,
//! so the next sync marks it saved instead of appending it again. Against
//! the testkit's fake IMAP, whose Message-ID search gets no answer.

use super::prefetch_tests::{imap_engine, raws, runtime_for_fakes};
use super::*;
use crate::outbox::Appended;
use mailcrane_core::outbox::CopiesAppended;
use mailcrane_store::{DraftFields, NewOutboxMessage, OutboxId, SentCopy};
use mailcrane_testkit::{FakeImap, Fault};

/// The message's Message-ID, without its angle brackets, as the outbox
/// stores it.
const MESSAGE_ID: &str = "sync-1996@example.org";

/// A message the server accepted, its Sent copy due at once.
fn sent_message(path: &str, account: AccountId) -> OutboxId {
    let store = Store::open(path).expect("store");
    let raw = format!(
        "From: alice@example.org\r\nTo: bob@example.net\r\nMessage-ID: <{MESSAGE_ID}>\r\n\
         Subject: Sent copy\r\n\r\nHello\r\n"
    )
    .into_bytes();
    let id = store
        .insert_outbox(
            &NewOutboxMessage {
                account_id: account,
                raw,
                envelope_from: "alice@example.org".into(),
                envelope_to: vec!["bob@example.net".into()],
                message_id_header: MESSAGE_ID.into(),
                fields: DraftFields::default(),
                not_before: 0,
                scheduled: false,
                draft_message_id: None,
                draft_server_copy: None,
            },
            0,
        )
        .expect("queued");
    assert!(store.claim_outbox(id).expect("claim"));
    store.outbox_sent(id, &[], 0).expect("sent");
    id
}

/// Makes the write recording a copy as saved fail `times` times, from a
/// second connection.
fn fail_saved_writes(path: &str, times: usize) {
    let db = rusqlite::Connection::open(path).expect("db");
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS fail_saved (n INTEGER);
         CREATE TRIGGER IF NOT EXISTS fail_saved_write BEFORE UPDATE ON outbox
         WHEN NEW.sent_copy = 'saved' AND EXISTS (SELECT 1 FROM fail_saved)
         BEGIN
           DELETE FROM fail_saved WHERE rowid = (SELECT min(rowid) FROM fail_saved);
           SELECT RAISE(FAIL, 'test');
         END;",
    )
    .expect("trigger");
    for _ in 0..times {
        db.execute("INSERT INTO fail_saved (n) VALUES (1)", [])
            .expect("armed");
    }
}

fn copy_state(path: &str, id: OutboxId) -> SentCopy {
    Store::open(path)
        .expect("store")
        .get_outbox(id)
        .expect("read")
        .expect("row")
        .sent_copy
}

/// Before the fix, the sync's local changes forgot the copy, and the next
/// sync appended it a second time: its Message-ID search got no answer.
#[test]
fn a_copy_a_sync_appended_but_never_recorded_is_not_appended_again() {
    let runtime = runtime_for_fakes();
    let imap = runtime.block_on(async {
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .folder("INBOX", raws(1))
            .folder("Sent", vec![])
            .special_use("Sent", "\\Sent")
            // The copy's Message-ID search gets no answer, on each of the
            // two syncs (each fault fires once): it is appended anyway.
            .fault(Fault::SearchWithoutAnswerOnce("MESSAGE-ID".into()))
            .fault(Fault::SearchWithoutAnswerOnce("SYNC-1996".into()))
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, inbox) = imap_engine(&dir, &imap);
    let account = engine.folder_account(inbox).expect("account");
    engine.refresh_folders(account.0).expect("folders");
    let id = sent_message(&path, account);
    let scope = Store::open(&path).expect("store").cache_scope().to_owned();
    let appended = Appended { scope: &scope };
    let in_sent = || runtime.block_on(imap.mailbox().messages("Sent")).len();

    // Appended, then every try to record it fails; the sync goes on.
    fail_saved_writes(&path, 3);
    assert_eq!(engine.sync_folder(inbox.0), Ok(1));
    assert_eq!(copy_state(&path, id), SentCopy::Pending);
    assert_eq!(in_sent(), 1);
    assert_eq!(appended.ids(), [id], "remembered");

    // The database works again: the next sync marks it saved, and Sent
    // still has one copy.
    assert_eq!(engine.sync_folder(inbox.0), Ok(0));
    assert_eq!(copy_state(&path, id), SentCopy::Saved);
    assert_eq!(in_sent(), 1, "appended once");
    assert!(appended.ids().is_empty(), "forgotten once recorded");
}

/// A message already in a dev-mail Sent folder (#2536).
const SENT_FIXTURE: &[u8] = b"From: alice@example.org\r\nTo: bob@example.net\r\n\
Message-ID: <fixture-sent@example.org>\r\nSubject: Re: Train times\r\n\r\nFine.\r\n";

/// #2536: against a server built as `dev-mail` builds its IMAP (a
/// `Mailbox` with its six folders, Sent already holding mail, a set
/// UIDVALIDITY, a second user, the five SPECIAL-USE marks), the replay the
/// app runs after a send appends the copy, records it saved and lists it
/// in the app's Sent.
#[test]
fn the_replay_after_a_send_files_the_copy_on_a_dev_mail_style_server() {
    let runtime = runtime_for_fakes();
    let folders = |sent: Vec<Vec<u8>>| {
        mailcrane_testkit::Mailbox::new(&[
            ("INBOX", Vec::new()),
            ("Sent", sent),
            ("Drafts", Vec::new()),
            ("Archive", Vec::new()),
            ("Junk", Vec::new()),
            ("Trash", Vec::new()),
        ])
    };
    let imap = runtime.block_on(async {
        let mailbox = folders(vec![SENT_FIXTURE.to_vec()]);
        mailbox.set_uidvalidity(1_766_000_000);
        FakeImap::builder()
            .user("alice@example.org", "pw")
            .mailbox(mailbox)
            .account("test2@example.org", "pw", folders(Vec::new()))
            .special_use("Sent", "\\Sent")
            .special_use("Drafts", "\\Drafts")
            .special_use("Archive", "\\Archive")
            .special_use("Junk", "\\Junk")
            .special_use("Trash", "\\Trash")
            .start()
            .await
            .expect("fake imap")
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (_lease, engine, path, inbox) = imap_engine(&dir, &imap);
    let account = engine.folder_account(inbox).expect("account");
    engine.refresh_folders(account.0).expect("folders");
    let id = sent_message(&path, account);

    assert_eq!(engine.replay_actions(account.0), Ok(0), "nothing left");

    assert_eq!(
        runtime.block_on(imap.mailbox().messages("Sent")).len(),
        2,
        "the fixture and the copy"
    );
    assert_eq!(copy_state(&path, id), SentCopy::Saved);
    let store = Store::open(&path).expect("store");
    let sent = store
        .list_folders(account)
        .expect("folders")
        .into_iter()
        .find(|f| f.details.role == Some(mailcrane_store::FolderRole::Sent))
        .expect("a Sent folder")
        .id;
    assert!(
        store
            .find_message_by_header(sent, MESSAGE_ID)
            .expect("find")
            .is_some(),
        "listed in the app's Sent"
    );
}
