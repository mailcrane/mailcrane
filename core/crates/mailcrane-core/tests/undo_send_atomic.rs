//! #1151: Undo send and outbox Edit take a message out of the outbox and save
//! it as a draft in one store transaction. A failure at any step leaves the
//! message in the outbox as it was (still queued, so it will be sent) and no
//! draft; it is never in neither place, nor in both.
//!
//! Each failure is injected through a second connection to the same database
//! file: a trigger that aborts a step, a bad row that fails the read, or a
//! deferred foreign key that fails the commit itself.

// Lets clippy's test allowances (clippy.toml) cover the helpers too.
#![cfg(test)]

use mailcrane_core::compose::ComposeDraft;
use mailcrane_core::outbox::{edit, enqueue, undo_send, OutboxError};
use mailcrane_mime::OutgoingAttachment;
use mailcrane_store::{AccountId, NewAccount, OutboxId, OutboxState, Security, Store};
use proptest::prelude::*;
use std::path::{Path, PathBuf};

const NOW: i64 = 1_800_000_000;

/// The two ways out of the outbox into drafts.
#[derive(Debug, Clone, Copy)]
enum Way {
    Undo,
    Edit,
}

impl Way {
    /// Runs it: `Ok(true)` when a draft was made, `Ok(false)` when it was
    /// refused (too late, or not there).
    fn run(self, store: &Store, id: OutboxId) -> Result<bool, OutboxError> {
        match self {
            Way::Undo => undo_send(store, id, NOW).map(|d| d.is_some()),
            Way::Edit => match edit(store, id, NOW) {
                Ok(_) => Ok(true),
                Err(OutboxError::NotFound) => Ok(false),
                Err(e) => Err(e),
            },
        }
    }
}

struct Db {
    _dir: tempfile::TempDir,
    path: PathBuf,
    store: Store,
    account: AccountId,
}

fn db() -> Db {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("mail.db");
    let store = Store::open(&path).expect("store");
    let account = store
        .insert_account(&NewAccount {
            display_name: "Ann Example".into(),
            email: "ann@example.org".into(),
            imap_host: "localhost".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "localhost".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: "ann@example.org".into(),
        })
        .expect("account");
    Db {
        _dir: dir,
        path,
        store,
        account,
    }
}

fn queue(db: &Db, with_attachment: bool) -> OutboxId {
    queue_as(db, "Oops", with_attachment)
}

fn queue_as(db: &Db, subject: &str, with_attachment: bool) -> OutboxId {
    let draft = ComposeDraft {
        security: Default::default(),
        priority: Default::default(),
        request_read_receipt: false,
        keep_photo_details: false,
        account_id: db.account,
        to: vec!["Bob <bob@example.net>".into()],
        cc: vec![],
        bcc: vec![],
        subject: subject.into(),
        body_text: "Hello".into(),
        in_reply_to: None,
        references: vec![],
        attachments: if with_attachment {
            vec![OutgoingAttachment {
                filename: "notes.txt".into(),
                mime_type: "text/plain".into(),
                bytes: b"notes".to_vec(),
            }]
        } else {
            Vec::new()
        },
        forward_attachments_of: None,
        forward_excluded: Vec::new(),
        rich: None,
        identity: None,
    };
    enqueue(&db.store, &draft, NOW + 10, NOW).expect("queued")
}

/// SQL run on a second connection to the database file.
fn sql(path: &Path, batch: &str) {
    rusqlite::Connection::open(path)
        .expect("open")
        .execute_batch(batch)
        .expect("sql");
}

/// The message is in the outbox exactly as it was, and there is no draft.
fn untouched(db: &Db, id: OutboxId, before: &mailcrane_store::OutboxMessage) {
    let now = db
        .store
        .get_outbox(id)
        .expect("read")
        .expect("still in the outbox");
    assert_eq!(now.state, before.state);
    assert_eq!(now.raw, before.raw);
    assert_eq!(now.fields, before.fields);
    assert!(
        db.store.list_drafts(db.account).expect("drafts").is_empty(),
        "no draft"
    );
}

/// Each step that can fail, as the SQL that makes it fail.
const FAILURES: &[(&str, &str, bool)] = &[
    (
        "taking it out of the outbox",
        "CREATE TRIGGER fail BEFORE DELETE ON outbox BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        false,
    ),
    (
        "writing the draft",
        "CREATE TRIGGER fail BEFORE INSERT ON drafts BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        false,
    ),
    (
        "writing its attachments",
        "CREATE TRIGGER fail BEFORE INSERT ON draft_attachments BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        true,
    ),
    (
        "the commit",
        // A deferred foreign key is checked only at COMMIT.
        "CREATE TABLE tripwire (account INTEGER REFERENCES accounts(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER fail AFTER INSERT ON drafts BEGIN INSERT INTO tripwire VALUES (-1); END;",
        false,
    ),
];

#[test]
fn a_failure_at_any_step_leaves_the_message_queued_and_no_draft() {
    for way in [Way::Undo, Way::Edit] {
        for (step, inject, with_attachment) in FAILURES {
            let db = db();
            let id = queue(&db, *with_attachment);
            let before = db.store.get_outbox(id).expect("read").expect("queued");
            sql(&db.path, inject);
            let result = way.run(&db.store, id);
            assert!(
                matches!(result, Err(OutboxError::Store(_))),
                "{way:?}, failing at {step}: {result:?}"
            );
            untouched(&db, id, &before);
            assert_eq!(before.state, OutboxState::Queued);

            // The failure gone, the same message can still be taken back once.
            sql(
                &db.path,
                "DROP TRIGGER fail; DROP TABLE IF EXISTS tripwire;",
            );
            assert!(way.run(&db.store, id).expect("retry"), "{way:?} {step}");
            assert!(db.store.get_outbox(id).expect("read").is_none());
            assert_eq!(db.store.list_drafts(db.account).expect("drafts").len(), 1);
        }
    }
}

#[test]
fn a_row_that_cannot_be_read_changes_nothing() {
    for way in [Way::Undo, Way::Edit] {
        let db = db();
        let id = queue(&db, false);
        // Not text: reading the message fails before anything is changed.
        sql(
            &db.path,
            &format!("UPDATE outbox SET subject = x'80' WHERE id = {}", id.0),
        );
        let result = way.run(&db.store, id);
        assert!(
            matches!(result, Err(OutboxError::Store(_))),
            "{way:?}: {result:?}"
        );
        let rows: i64 = rusqlite::Connection::open(&db.path)
            .expect("open")
            .query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0))
            .expect("count");
        assert_eq!(rows, 1, "{way:?}: still in the outbox");
        assert!(db.store.list_drafts(db.account).expect("drafts").is_empty());
    }
}

#[test]
fn a_message_the_sender_has_claimed_is_left_alone() {
    for way in [Way::Undo, Way::Edit] {
        let db = db();
        let id = queue(&db, false);
        assert!(db.store.claim_outbox(id).expect("claim"));
        let before = db.store.get_outbox(id).expect("read").expect("claimed");
        assert!(!way.run(&db.store, id).expect("refused"), "{way:?}");
        untouched(&db, id, &before);
        assert_eq!(before.state, OutboxState::Sending);
    }
}

#[test]
fn undo_after_the_message_was_sent_is_too_late_and_keeps_the_record() {
    let db = db();
    let id = queue(&db, false);
    assert!(db.store.claim_outbox(id).expect("claim"));
    db.store.outbox_sent(id, &[], NOW + 10).expect("sent");
    let before = db.store.get_outbox(id).expect("read").expect("sent record");
    assert_eq!(undo_send(&db.store, id, NOW).expect("undo"), None);
    untouched(&db, id, &before);
    assert_eq!(
        undo_send(&db.store, OutboxId(999), NOW).expect("undo"),
        None,
        "nothing there"
    );
}

#[derive(Debug, Clone)]
enum Op {
    Enqueue,
    Undo(usize),
    Edit(usize),
    /// The sender takes it (queued to sending).
    Claim(usize),
    /// The sender finishes it (sending to a sent record).
    Sent(usize),
    /// Undo (or Edit) with [FAILURES] entry `.0` injected.
    Failing(usize, usize, bool),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        Just(Op::Enqueue),
        any::<usize>().prop_map(Op::Undo),
        any::<usize>().prop_map(Op::Edit),
        any::<usize>().prop_map(Op::Claim),
        any::<usize>().prop_map(Op::Sent),
        (0..FAILURES.len(), any::<usize>(), any::<bool>())
            .prop_map(|(step, i, edit)| Op::Failing(step, i, edit)),
    ]
}

/// Every row of the outbox, sent records too (the outbox screen hides most).
fn outbox_rows(db: &Db) -> Vec<mailcrane_store::OutboxMessage> {
    let conn = rusqlite::Connection::open(&db.path).expect("open");
    let mut ids = conn
        .prepare("SELECT id FROM outbox ORDER BY id")
        .expect("sql");
    let ids: Vec<i64> = ids
        .query_map([], |r| r.get(0))
        .expect("query")
        .map(|id| id.expect("id"))
        .collect();
    ids.into_iter()
        .map(|id| {
            db.store
                .get_outbox(OutboxId(id))
                .expect("read")
                .expect("row")
        })
        .collect()
}

/// The outbox message the op picks, if any.
fn pick(db: &Db, i: usize) -> Option<mailcrane_store::OutboxMessage> {
    let all = outbox_rows(db);
    (!all.is_empty()).then(|| all[i % all.len()].clone())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]

    /// #1151's oracle: whatever runs and whatever fails, after every step each
    /// message is in exactly one place: the outbox (queued, being sent, or a
    /// sent record) or drafts. Never neither, never both.
    #[test]
    fn each_message_is_always_in_exactly_one_place(ops in prop::collection::vec(op(), 1..20)) {
        let db = db();
        let mut subjects: Vec<String> = Vec::new();
        let mut with_files: Vec<String> = Vec::new();
        for op in ops {
            match op {
                Op::Enqueue => {
                    let subject = format!("message {}", subjects.len());
                    let files = subjects.len().is_multiple_of(3);
                    queue_as(&db, &subject, files);
                    if files {
                        with_files.push(subject.clone());
                    }
                    subjects.push(subject);
                }
                Op::Undo(i) => {
                    if let Some(m) = pick(&db, i) {
                        let queued = m.state == OutboxState::Queued;
                        prop_assert_eq!(Way::Undo.run(&db.store, m.id).expect("undo"), queued);
                    }
                }
                Op::Edit(i) => {
                    if let Some(m) = pick(&db, i) {
                        // Queued or failed only: never one being sent or a sent record (#1168 review).
                        let editable = matches!(m.state, OutboxState::Queued | OutboxState::Failed);
                        prop_assert_eq!(Way::Edit.run(&db.store, m.id).expect("edit"), editable);
                    }
                }
                Op::Claim(i) => {
                    if let Some(m) = pick(&db, i) {
                        db.store.claim_outbox(m.id).expect("claim");
                    }
                }
                Op::Sent(i) => {
                    if let Some(m) = pick(&db, i).filter(|m| m.state == OutboxState::Sending) {
                        db.store.outbox_sent(m.id, &[], NOW + 10).expect("sent");
                    }
                }
                Op::Failing(step, i, edit) => {
                    if let Some(m) = pick(&db, i) {
                        let (_, inject, needs_files) = FAILURES[step];
                        // Without attachments, that step never runs, so nothing fails.
                        let fails = !needs_files || with_files.contains(&m.fields.subject);
                        sql(&db.path, inject);
                        let way = if edit { Way::Edit } else { Way::Undo };
                        let result = way.run(&db.store, m.id);
                        sql(&db.path, "DROP TRIGGER fail; DROP TABLE IF EXISTS tripwire;");
                        // Refused (not takeable) or failed: never taken.
                        if fails {
                            prop_assert!(!matches!(result, Ok(true)), "{:?}", result);
                        }
                    }
                }
            }
            let outbox = outbox_rows(&db);
            let drafts = db.store.list_drafts(db.account).expect("drafts");
            for subject in &subjects {
                let places = outbox.iter().filter(|m| &m.fields.subject == subject).count()
                    + drafts.iter().filter(|d| &d.fields.subject == subject).count();
                prop_assert_eq!(places, 1, "{} after {:?}", subject, op);
            }
        }
    }
}
