//! #1364: Delete in the Outbox holds the message in `outbox_deleted`, and
//! Undo puts it back exactly as it was. A held message is in no outbox
//! query, so nothing sends it, and it is purged once its window passed.

use mailcrane_store::{
    AccountId, DraftFields, InviteAnswer, InviteKey, InviteReplyState, NewAccount,
    NewOutboxMessage, OutboxId, OutboxState, Security, SentCopy, Store, StoreError,
};
use rusqlite::types::Value;
use rusqlite::Connection;

type R = Result<(), Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000;
const WINDOW: i64 = 30;

fn account(store: &Store, email: &str) -> Result<AccountId, StoreError> {
    store.insert_account(&NewAccount {
        display_name: "Ann".into(),
        email: email.into(),
        imap_host: "localhost".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "localhost".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: email.into(),
    })
}

fn message(account: AccountId, n: u32) -> NewOutboxMessage {
    NewOutboxMessage {
        account_id: account,
        raw: format!("Subject: Hi {n}\r\n\r\nHello\r\n").into_bytes(),
        envelope_from: "ann@example.org".into(),
        envelope_to: vec!["bob@example.net".into(), "cy@example.net".into()],
        message_id_header: format!("m{n}@example.org"),
        fields: DraftFields {
            subject: format!("Hi {n}"),
            to: vec!["bob@example.net".into(), "cy@example.net".into()],
            cc: vec!["dee@example.net".into()],
            body: "Hello".into(),
            references: vec!["<p@example.net>".into()],
            in_reply_to: Some("<p@example.net>".into()),
            priority: mailcrane_store::Priority::High,
            rich_json: Some("{}".into()),
            ..Default::default()
        },
        not_before: NOW,
        scheduled: false,
        draft_message_id: Some(format!("d{n}@example.org")),
        draft_server_copy: None,
    }
}

/// Every column of the row, as SQLite stores it.
fn raw_row(conn: &Connection, table: &str, id: OutboxId) -> Result<Vec<Value>, rusqlite::Error> {
    let mut stmt = conn.prepare(&format!("SELECT * FROM {table} WHERE id = ?1"))?;
    let n = stmt.column_count();
    stmt.query_row([id.0], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect())
}

fn count(conn: &Connection, table: &str) -> Result<i64, rusqlite::Error> {
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
}

#[test]
fn a_held_message_comes_back_with_every_column_as_it_was() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let ann = account(&store, "ann@example.org")?;
    // A rich, high-priority message that failed twice, with a retry time and
    // a Sent copy retry time, so few columns are at their default.
    let id = store.insert_outbox(&message(ann, 1), NOW)?;
    store.outbox_retry_at(id, 2, NOW + 60, "network")?;
    store.defer_sent_copy(id, 3, NOW + 90)?;
    let conn = Connection::open(&path)?;
    let before = raw_row(&conn, "outbox", id)?;
    let listed = store.list_outbox(ann)?;

    let held = store.hold_outbox(id, NOW + 1)?.ok_or("held")?;
    assert_eq!(Some(held), listed.first().cloned(), "returns it as it was");
    assert!(store.get_outbox(id)?.is_none());
    assert!(store.list_outbox(ann)?.is_empty());
    assert!(
        store.due_outbox(ann, NOW + 1_000)?.is_empty(),
        "nothing sends it"
    );
    assert!(!store.claim_outbox(id)?, "the sender can't claim it");
    assert!(!store.requeue_outbox(id, NOW + 2)?, "Retry can't queue it");
    assert!(store.outbox_accounts()?.is_empty());
    assert_eq!(store.next_outbox_attempt(ann)?, None);

    assert!(store.restore_outbox(id, NOW + 2, WINDOW)?);
    assert_eq!(
        raw_row(&conn, "outbox", id)?,
        before,
        "every column, same id"
    );
    assert_eq!(store.list_outbox(ann)?, listed);
    assert_eq!(count(&conn, "outbox_deleted")?, 0);
    Ok(())
}

#[test]
fn outbox_deleted_holds_every_outbox_column() -> R {
    // A column added to `outbox` without one here would be lost by a
    // delete and Undo.
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    drop(Store::open(&path)?);
    let conn = Connection::open(&path)?;
    let columns = |table: &str| -> Result<Vec<String>, rusqlite::Error> {
        conn.prepare(&format!("PRAGMA table_info({table})"))?
            .query_map([], |r| r.get(1))?
            .collect()
    };
    // `deleted_at` is the table's own column; a later `ALTER TABLE .. ADD
    // COLUMN` (0048's `encrypted`) lands after it, so it is found by name.
    let mut held = columns("outbox_deleted")?;
    let at = held.iter().position(|c| c == "deleted_at");
    assert!(at.is_some(), "outbox_deleted has deleted_at");
    held.remove(at.unwrap_or_default());
    assert_eq!(held, columns("outbox")?);
    Ok(())
}

#[test]
fn a_message_being_sent_is_not_held() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let id = store.insert_outbox(&message(ann, 1), NOW)?;
    assert!(store.claim_outbox(id)?);
    assert!(store.hold_outbox(id, NOW)?.is_none());
    assert_eq!(
        store.get_outbox(id)?.map(|m| m.state),
        Some(OutboxState::Sending)
    );
    assert!(!store.restore_outbox(id, NOW, WINDOW)?);
    assert!(store.hold_outbox(OutboxId(999), NOW)?.is_none());
    Ok(())
}

#[test]
fn undo_after_the_window_or_twice_changes_nothing() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let late = store.insert_outbox(&message(ann, 1), NOW)?;
    let twice = store.insert_outbox(&message(ann, 2), NOW)?;
    store.hold_outbox(late, NOW)?.ok_or("held")?;
    store.hold_outbox(twice, NOW)?.ok_or("held")?;

    assert!(!store.restore_outbox(late, NOW + WINDOW + 1, WINDOW)?);
    assert!(store.get_outbox(late)?.is_none());
    assert!(
        store.restore_outbox(twice, NOW + WINDOW, WINDOW)?,
        "the edge"
    );
    assert!(!store.restore_outbox(twice, NOW + WINDOW, WINDOW)?);
    assert_eq!(store.list_outbox(ann)?.len(), 1);
    Ok(())
}

#[test]
fn the_purge_forgets_only_messages_past_their_window() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let old = store.insert_outbox(&message(ann, 1), NOW)?;
    let new = store.insert_outbox(&message(ann, 2), NOW)?;
    store.hold_outbox(old, NOW)?.ok_or("held")?;
    store.hold_outbox(new, NOW + 10)?.ok_or("held")?;

    assert_eq!(store.purge_deleted_outbox(NOW)?, 0);
    assert_eq!(store.purge_deleted_outbox(NOW + 5)?, 1);
    assert!(
        !store.restore_outbox(old, NOW + 6, 1_000)?,
        "purged for good"
    );
    assert!(store.restore_outbox(new, NOW + 11, WINDOW)?);
    Ok(())
}

#[test]
fn a_new_message_never_takes_a_held_id() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let id = store.insert_outbox(&message(ann, 1), NOW)?;
    store.hold_outbox(id, NOW)?.ok_or("held")?;
    let next = store.insert_outbox(&message(ann, 2), NOW)?;
    assert_ne!(next, id);
    assert!(store.restore_outbox(id, NOW, WINDOW)?);
    assert_eq!(store.list_outbox(ann)?.len(), 2);
    Ok(())
}

#[test]
fn a_sent_message_whose_copy_failed_comes_back_sent() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let id = store.insert_outbox(&message(ann, 1), NOW)?;
    assert!(store.claim_outbox(id)?);
    store.outbox_sent(id, &[], NOW + 1)?;
    store.set_sent_copy(id, SentCopy::Failed)?;
    let before = store.get_outbox(id)?;
    store.hold_outbox(id, NOW + 2)?.ok_or("held")?;
    assert!(store.restore_outbox(id, NOW + 3, WINDOW)?);
    let after = store.get_outbox(id)?;
    assert_eq!(after, before);
    assert_eq!(after.map(|m| m.state), Some(OutboxState::Sent));
    Ok(())
}

#[test]
fn each_account_holds_its_own() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let bob = account(&store, "bob@example.org")?;
    let a = store.insert_outbox(&message(ann, 1), NOW)?;
    let b = store.insert_outbox(&message(bob, 2), NOW)?;
    store.hold_outbox(a, NOW)?.ok_or("held")?;
    assert_eq!(store.list_outbox(bob)?.first().map(|m| m.id), Some(b));
    assert!(store.restore_outbox(a, NOW, WINDOW)?);
    assert_eq!(
        store.list_outbox(ann)?.first().map(|m| m.account_id),
        Some(ann)
    );
    assert_eq!(store.list_outbox(bob)?.len(), 1);
    // Removing the account takes its held messages with it.
    store.hold_outbox(a, NOW)?.ok_or("held")?;
    store.delete_account(ann)?;
    assert!(!store.restore_outbox(a, NOW, WINDOW)?);
    Ok(())
}

fn invite_key(account: AccountId) -> InviteKey {
    InviteKey {
        account_id: account,
        ical_uid: "event-1@example.com".into(),
        recurrence_id: String::new(),
    }
}

#[test]
fn a_held_invite_reply_keeps_its_answer_until_it_is_purged() -> R {
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let k = invite_key(ann);
    let id = store
        .insert_invite_reply(&k, 0, InviteAnswer::Accepted, &message(ann, 1), NOW)?
        .ok_or("recorded")?;

    store.hold_outbox(id, NOW)?.ok_or("held")?;
    let row = store.invite_reply(&k)?.ok_or("kept while held")?;
    assert_eq!(
        (row.answer, row.state, row.outbox_id),
        (InviteAnswer::Accepted, InviteReplyState::Pending, Some(id))
    );
    assert!(store.restore_outbox(id, NOW + 1, WINDOW)?);
    let row = store.invite_reply(&k)?.ok_or("kept after Undo")?;
    assert_eq!(
        (row.state, row.outbox_id),
        (InviteReplyState::Pending, Some(id))
    );
    assert!(store.is_invite_reply(id)?);

    // Held again, and this time the window passes: the invite is
    // unanswered, as after a delete without Undo.
    store.hold_outbox(id, NOW + 2)?.ok_or("held")?;
    assert_eq!(store.purge_deleted_outbox(NOW + 3)?, 1);
    assert!(store.invite_reply(&k)?.is_none());
    Ok(())
}

#[test]
fn answering_again_while_the_last_reply_is_held_keeps_the_answer_sent_before() -> R {
    // Review on #1364: the held reply kept its row pending, so a new answer
    // in the window found no sent answer to fall back to, and an Undo would
    // have sent two answers.
    let store = Store::open_in_memory()?;
    let ann = account(&store, "ann@example.org")?;
    let k = invite_key(ann);
    let first = store
        .insert_invite_reply(&k, 1, InviteAnswer::Accepted, &message(ann, 1), NOW)?
        .ok_or("recorded")?;
    assert!(store.claim_outbox(first)?);
    store.outbox_sent(first, &[], NOW + 1)?;
    let second = store
        .insert_invite_reply(&k, 2, InviteAnswer::Declined, &message(ann, 2), NOW + 2)?
        .ok_or("recorded")?;
    store.hold_outbox(second, NOW + 3)?.ok_or("held")?;

    let third = store
        .insert_invite_reply(&k, 2, InviteAnswer::Tentative, &message(ann, 3), NOW + 4)?
        .ok_or("recorded")?;
    assert!(
        !store.restore_outbox(second, NOW + 5, WINDOW)?,
        "the held answer is gone"
    );
    // The new one taken back: the answer sent before is what stands.
    store.take_outbox(third)?.ok_or("taken")?;
    let row = store.invite_reply(&k)?.ok_or("the sent answer")?;
    assert_eq!(
        (row.sequence, row.answer, row.state),
        (1, InviteAnswer::Accepted, InviteReplyState::Sent)
    );
    Ok(())
}
