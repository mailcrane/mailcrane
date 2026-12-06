//! A moved message keeps its downloaded body (#1457): completing the move
//! stashes it, and the destination's row adopts it when its sync stores it.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const RAW: &[u8] =
    b"Message-ID: <m1@example.org>\r\nSubject: Hello\r\n\r\nzebrafinch caf\xc3\xa9\r\n";

fn account() -> NewAccount {
    NewAccount {
        display_name: "Alice".into(),
        email: "alice@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 587,
        smtp_security: Security::Starttls,
        username: "alice".into(),
    }
}

fn folder(account_id: AccountId, name: &str) -> NewFolder {
    NewFolder {
        account_id,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: None,
        uidvalidity: Some(1),
        uidnext: Some(10),
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    }
}

fn header(folder_id: FolderId, uid: u32, message_id: &str) -> NewMessageHeader {
    NewMessageHeader {
        folder_id,
        uid,
        message_id_header: Some(message_id.into()),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: "Hello".into(),
        from_name: Some("Bob".into()),
        from_addr: Some("bob@example.org".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: 1_700_000_000,
        internal_date: 1_700_000_100,
        size: i64::try_from(RAW.len()).unwrap_or(0),
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    }
}

fn attachments() -> Vec<NewAttachment> {
    vec![
        NewAttachment {
            part_id: "2".into(),
            filename: Some("a.pdf".into()),
            mime_type: "application/pdf".into(),
            size: 1234,
            content_id: None,
            is_inline: false,
        },
        NewAttachment {
            part_id: "3".into(),
            filename: None,
            mime_type: "image/png".into(),
            size: 99,
            content_id: Some("<img@x>".into()),
            is_inline: true,
        },
    ]
}

struct Fixture {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    store: Store,
    account: AccountId,
    inbox: FolderId,
    dest: FolderId,
    other: FolderId,
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let account = store.insert_account(&account())?;
    let inbox = store.upsert_folder(&folder(account, "INBOX"))?;
    let dest = store.upsert_folder(&folder(account, "D"))?;
    let other = store.upsert_folder(&folder(account, "E"))?;
    Ok(Fixture {
        _dir: dir,
        path,
        store,
        account,
        inbox,
        dest,
        other,
    })
}

impl Fixture {
    /// A fetched Inbox row: body, snippet, 2 attachments, body text.
    fn fetched(&self, uid: u32, message_id: &str, text: &str) -> Result<OpMessage, StoreError> {
        let id = self
            .store
            .upsert_message_header(&header(self.inbox, uid, message_id))?;
        self.store.store_parsed_body(
            id,
            RAW,
            1_700_000_500,
            "zebrafinch café",
            Some(BodyFiles::all_listed(&attachments())),
        )?;
        self.store.index_body_text(id, text)?;
        Ok(OpMessage {
            message_id: id,
            uid,
        })
    }

    fn move_to(&self, to: FolderId, m: OpMessage) -> Result<OpId, Box<dyn std::error::Error>> {
        Ok(self
            .store
            .queue_op(self.account, OpKind::Move, self.inbox, Some(to), &[m], 0)?
            .ok_or("queued")?)
    }

    fn stashed(&self) -> Result<i64, Box<dyn std::error::Error>> {
        let conn = rusqlite::Connection::open(&self.path)?;
        Ok(conn.query_row("SELECT count(*) FROM moved_bodies", [], |r| r.get(0))?)
    }

    fn sql(&self, sql: &str) -> Result<(), Box<dyn std::error::Error>> {
        rusqlite::Connection::open(&self.path)?.execute_batch(sql)?;
        Ok(())
    }

    fn sync_into(&self, h: NewMessageHeader) -> Result<MessageId, Box<dyn std::error::Error>> {
        let ids = self.store.store_header_batch(h.folder_id, &[h], &[], &[])?;
        Ok(ids.first().copied().ok_or("stored")?)
    }

    fn search(&self, term: &str) -> Result<Vec<MessageHeader>, StoreError> {
        self.store.search_messages(&SearchFilter {
            account: Some(self.account),
            account_name: None,
            folder: None,
            folder_name: None,
            folder_role: None,
            fts: Some(format!("\"{term}\"")),
            unread: false,
            flagged: false,
            has_attachment: false,
            labels: Vec::new(),
            after: None,
            before: None,
            limit: 50,
        })
    }
}

fn details(a: Vec<AttachmentMeta>) -> Vec<NewAttachment> {
    a.into_iter().map(|a| a.details).collect()
}

#[test]
fn moved_body_is_adopted_by_the_destination_row() -> R {
    let f = fixture()?;
    let m = f.fetched(1, "<m1@example.org>", "zebrafinch café")?;
    let op = f.move_to(f.dest, m)?;
    f.store.complete_op(op, true)?;
    assert!(f.store.get_message_header(m.message_id)?.is_none());
    assert_eq!(f.stashed()?, 1);
    assert!(f.search("zebrafinch")?.is_empty());

    let id = f.sync_into(header(f.dest, 7, "<m1@example.org>"))?;
    let row = f.store.get_message_header(id)?.ok_or("row")?;
    assert_eq!(row.body_state, BodyState::Fetched);
    assert_eq!(f.store.get_body(id)?.as_deref(), Some(RAW));
    assert_eq!(row.details.snippet, "zebrafinch café");
    assert!(row.details.has_attachments);
    assert_eq!(details(f.store.list_attachments(id)?), attachments());
    let found = f.search("zebrafinch")?;
    assert_eq!(found.iter().map(|h| h.id).collect::<Vec<_>>(), [id]);
    // Non-ASCII text is carried byte for byte.
    assert_eq!(f.search("café")?.len(), 1);
    assert_eq!(f.stashed()?, 0);
    Ok(())
}

#[test]
fn a_move_not_yet_expunged_is_stashed_too() -> R {
    let f = fixture()?;
    let m = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, m)?;
    f.store.complete_op(op, false)?;
    assert_eq!(f.stashed()?, 1);
    assert_eq!(f.store.get_body(m.message_id)?.as_deref(), Some(RAW));
    Ok(())
}

#[test]
fn no_adoption_unless_all_four_keys_match() -> R {
    let f = fixture()?;
    let m = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, m)?;
    f.store.complete_op(op, true)?;
    let other_id = header(f.dest, 7, "<other@example.org>");
    let mut other_size = header(f.dest, 8, "<m1@example.org>");
    other_size.size += 1;
    let mut other_date = header(f.dest, 9, "<m1@example.org>");
    other_date.internal_date += 1;
    let other_folder = header(f.other, 7, "<m1@example.org>");
    for h in [other_id, other_size, other_date, other_folder] {
        let id = f.sync_into(h)?;
        let row = f.store.get_message_header(id)?.ok_or("row")?;
        assert_eq!(row.body_state, BodyState::None);
        assert_eq!(f.store.get_body(id)?, None);
        assert_eq!(f.stashed()?, 1);
    }
    assert!(f.search("zebrafinch")?.is_empty());
    Ok(())
}

#[test]
fn unfetched_or_unidentified_rows_are_not_stashed() -> R {
    let f = fixture()?;
    let plain = f
        .store
        .upsert_message_header(&header(f.inbox, 1, "<m1@example.org>"))?;
    let mut none = header(f.inbox, 2, "");
    none.message_id_header = None;
    let none = f.store.upsert_message_header(&none)?;
    f.store.store_body(none, RAW, 1)?;
    let empty = f.store.upsert_message_header(&header(f.inbox, 3, ""))?;
    f.store.store_body(empty, RAW, 1)?;
    for (id, uid) in [(plain, 1), (none, 2), (empty, 3)] {
        let op = f.move_to(
            f.dest,
            OpMessage {
                message_id: id,
                uid,
            },
        )?;
        f.store.complete_op(op, true)?;
    }
    assert_eq!(f.stashed()?, 0);
    Ok(())
}

#[test]
fn flag_ops_stash_nothing() -> R {
    let f = fixture()?;
    let m = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let op = f
        .store
        .queue_op(f.account, OpKind::MarkRead, f.inbox, None, &[m], 0)?
        .ok_or("queued")?;
    f.store.complete_op(op, false)?;
    assert_eq!(f.stashed()?, 0);
    Ok(())
}

#[test]
fn undo_and_failure_stash_nothing() -> R {
    let f = fixture()?;
    let a = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let b = f.fetched(2, "<m2@example.org>", "zebrafinch")?;
    f.move_to(f.dest, a)?;
    assert!(f.store.cancel_queued(a.message_id)?.is_some());
    let op = f.move_to(f.dest, b)?;
    f.store.fail_op(op)?;
    assert_eq!(f.stashed()?, 0);
    for m in [a, b] {
        assert_eq!(f.store.get_body(m.message_id)?.as_deref(), Some(RAW));
    }
    assert_eq!(f.search("zebrafinch")?.len(), 2);
    Ok(())
}

#[test]
fn stash_rows_older_than_7_days_are_pruned() -> R {
    let f = fixture()?;
    let a = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, a)?;
    f.store.complete_op(op, true)?;
    f.sql("UPDATE moved_bodies SET stashed_at = stashed_at - 8 * 86400")?;
    let b = f.fetched(2, "<m2@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, b)?;
    f.store.complete_op(op, true)?;
    assert_eq!(f.stashed()?, 1);
    // The pruned one isn't adopted.
    let id = f.sync_into(header(f.dest, 7, "<m1@example.org>"))?;
    assert_eq!(f.store.get_body(id)?, None);
    Ok(())
}

#[test]
fn forgetting_bodies_empties_the_stash() -> R {
    let f = fixture()?;
    let a = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let b = f.fetched(2, "<m2@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, a)?;
    f.store.complete_op(op, true)?;
    let op = f.move_to(f.other, b)?;
    f.store.complete_op(op, true)?;
    f.store.forget_downloaded_bodies(Some(f.dest))?;
    assert_eq!(f.stashed()?, 1);
    let id = f.sync_into(header(f.dest, 7, "<m1@example.org>"))?;
    assert_eq!(f.store.get_body(id)?, None);
    f.store.forget_downloaded_bodies(None)?;
    assert_eq!(f.stashed()?, 0);
    Ok(())
}

#[test]
fn empty_body_text_stays_empty() -> R {
    let f = fixture()?;
    let m = f.fetched(1, "<m1@example.org>", "")?;
    let op = f.move_to(f.dest, m)?;
    f.store.complete_op(op, true)?;
    let id = f.sync_into(header(f.dest, 7, "<m1@example.org>"))?;
    assert_eq!(f.store.get_body(id)?.as_deref(), Some(RAW));
    assert!(f.search("zebrafinch")?.is_empty());
    Ok(())
}

#[test]
fn the_stash_goes_with_its_folder_and_account() -> R {
    let f = fixture()?;
    let m = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, m)?;
    f.store.complete_op(op, true)?;
    f.sql(&format!("DELETE FROM folders WHERE id = {}", f.dest.0))?;
    assert_eq!(f.stashed()?, 0);
    let m = f.fetched(2, "<m2@example.org>", "zebrafinch")?;
    let op = f.move_to(f.other, m)?;
    f.store.complete_op(op, true)?;
    f.store.delete_account(f.account)?;
    assert_eq!(f.stashed()?, 0);
    Ok(())
}

/// Inbox to D, D synced, then D to E: E's row gets the body, and nothing is
/// left for D to adopt again.
#[test]
fn a_second_move_carries_the_body_on() -> R {
    let f = fixture()?;
    let m = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, m)?;
    f.store.complete_op(op, true)?;
    let in_d = f.sync_into(header(f.dest, 7, "<m1@example.org>"))?;
    let op = f
        .store
        .queue_op(
            f.account,
            OpKind::Move,
            f.dest,
            Some(f.other),
            &[OpMessage {
                message_id: in_d,
                uid: 7,
            }],
            0,
        )?
        .ok_or("queued")?;
    f.store.complete_op(op, true)?;
    assert_eq!(f.stashed()?, 1);
    let in_e = f.sync_into(header(f.other, 3, "<m1@example.org>"))?;
    assert_eq!(f.store.get_body(in_e)?.as_deref(), Some(RAW));
    assert_eq!(f.stashed()?, 0);
    // D syncs a stale copy again: nothing is left to adopt.
    let again = f.sync_into(header(f.dest, 8, "<m1@example.org>"))?;
    assert_eq!(f.store.get_body(again)?, None);
    Ok(())
}

/// A message moved twice before its destination synced keeps one stash row,
/// for its newest destination.
#[test]
fn a_message_is_stashed_once() -> R {
    let f = fixture()?;
    let m = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, m)?;
    f.store.complete_op(op, false)?;
    let op = f.move_to(f.other, m)?;
    f.store.complete_op(op, true)?;
    assert_eq!(f.stashed()?, 1);
    let id = f.sync_into(header(f.other, 3, "<m1@example.org>"))?;
    assert_eq!(f.store.get_body(id)?.as_deref(), Some(RAW));
    Ok(())
}

/// A bulk move stashes with one statement: 1,000 fetched rows take well
/// under a second's work, with no per-row loop through Rust.
#[test]
fn a_bulk_move_stashes_every_row_quickly() -> R {
    let f = fixture()?;
    let mut rows = Vec::new();
    for uid in 1..=1000u32 {
        rows.push(f.fetched(uid, &format!("<b{uid}@example.org>"), "zebrafinch")?);
    }
    let op = f
        .store
        .queue_op(f.account, OpKind::Move, f.inbox, Some(f.dest), &rows, 0)?
        .ok_or("queued")?;
    let started = std::time::Instant::now();
    f.store.complete_op(op, true)?;
    let took = started.elapsed();
    assert_eq!(f.stashed()?, 1000);
    // Generous for a debug build on a loaded CI runner.
    assert!(took < std::time::Duration::from_secs(10), "{took:?}");
    Ok(())
}

#[test]
fn a_local_account_move_stashes_nothing() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let account = store.insert_local_account(&account())?;
    let inbox = store.upsert_folder(&folder(account, "INBOX"))?;
    let dest = store.upsert_folder(&folder(account, "D"))?;
    let id = store.upsert_message_header(&header(inbox, 1, "<m1@example.org>"))?;
    store.store_body(id, RAW, 1)?;
    let op = store
        .queue_op(
            account,
            OpKind::Move,
            inbox,
            Some(dest),
            &[OpMessage {
                message_id: id,
                uid: 1,
            }],
            0,
        )?
        .ok_or("queued")?;
    assert!(store.complete_local_move(op)?);
    let conn = rusqlite::Connection::open(&path)?;
    let n: i64 = conn.query_row("SELECT count(*) FROM moved_bodies", [], |r| r.get(0))?;
    assert_eq!(n, 0);
    // The row itself moved, body and all.
    let row = store.get_message_header(id)?.ok_or("row")?;
    assert_eq!(row.details.folder_id, dest);
    let shown = store.list_messages(dest, 10, 0)?;
    assert_eq!(shown.iter().map(|h| h.id).collect::<Vec<_>>(), [id]);
    assert_eq!(store.get_body(id)?.as_deref(), Some(RAW));
    assert!(store.pending_ops(account)?.is_empty());
    Ok(())
}

/// #1457 review: a stash row that can't be copied never fails the folder's sync: it goes, and
/// the row is stored without a body, to download as usual.
#[test]
fn a_stash_row_that_cant_be_copied_doesnt_fail_the_sync() -> R {
    let f = fixture()?;
    let m = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, m)?;
    f.store.complete_op(op, true)?;
    // An attachment with none of its columns.
    f.sql("UPDATE moved_bodies SET attachments_json = '[{}]'")?;
    let id = f.sync_into(header(f.dest, 7, "<m1@example.org>"))?;
    let row = f.store.get_message_header(id)?.ok_or("row")?;
    assert_eq!(row.body_state, BodyState::None);
    assert_eq!(f.store.get_body(id)?, None);
    assert!(f.store.list_attachments(id)?.is_empty());
    assert!(f.search("zebrafinch")?.is_empty());
    assert_eq!(f.stashed()?, 0);
    Ok(())
}

/// #1457 review: stash rows left 7 days unadopted go without another move completing.
#[test]
fn old_stash_rows_are_pruned_on_their_own() -> R {
    let f = fixture()?;
    let a = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, a)?;
    f.store.complete_op(op, true)?;
    f.store.prune_moved_bodies()?;
    assert_eq!(f.stashed()?, 1, "a fresh one stays");
    f.sql("UPDATE moved_bodies SET stashed_at = stashed_at - 8 * 86400")?;
    f.store.prune_moved_bodies()?;
    assert_eq!(f.stashed()?, 0);
    Ok(())
}

/// #1448 review: a completed move leaves its destination owed a sync in the store, not only in
/// the replay's report, until the sync says it ran; a folder removed goes from the list.
#[test]
fn a_completed_move_leaves_its_destination_owed_a_sync() -> R {
    let f = fixture()?;
    assert!(f.store.moved_into_unsynced(f.account)?.is_empty());
    let a = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, a)?;
    assert!(f.store.moved_into_unsynced(f.account)?.is_empty(), "queued");
    f.store.complete_op(op, true)?;
    let b = f.fetched(2, "<m2@example.org>", "zebrafinch")?;
    let op = f.move_to(f.other, b)?;
    // Not yet expunged from the source: still owed.
    f.store.complete_op(op, false)?;
    let c = f.fetched(3, "<m3@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, c)?;
    f.store.complete_op(op, true)?;
    assert_eq!(f.store.moved_into_unsynced(f.account)?, [f.dest, f.other]);
    // A reopened store still knows.
    let reopened = Store::open(&f.path)?;
    assert_eq!(reopened.moved_into_unsynced(f.account)?, [f.dest, f.other]);
    f.store.moved_into_synced(f.dest)?;
    assert_eq!(f.store.moved_into_unsynced(f.account)?, [f.other]);
    f.sql(&format!(
        "PRAGMA foreign_keys = ON; DELETE FROM folders WHERE id = {}",
        f.other.0
    ))?;
    assert!(f.store.moved_into_unsynced(f.account)?.is_empty());
    Ok(())
}

/// Undo and a refusal owe no sync: nothing reached the destination.
#[test]
fn undo_and_failure_owe_no_sync() -> R {
    let f = fixture()?;
    let a = f.fetched(1, "<m1@example.org>", "zebrafinch")?;
    let op = f.move_to(f.dest, a)?;
    f.store.fail_op(op)?;
    assert!(f.store.moved_into_unsynced(f.account)?.is_empty());
    Ok(())
}

/// #1448 review (#1156): a local account's move carries what its row hid to the destination,
/// as a server account's does, and the source's hide goes.
#[test]
fn a_local_account_move_carries_its_hidden_colours() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let account = store.insert_local_account(&account())?;
    let inbox = store.upsert_folder(&folder(account, "INBOX"))?;
    let dest = store.upsert_folder(&folder(account, "D"))?;
    let id = store.upsert_message_header(&header(inbox, 1, "<m1@example.org>"))?;
    let conn = rusqlite::Connection::open(&path)?;
    conn.execute(
        "INSERT INTO local_colour_hidden (account_id, folder_id, message_id_header, label) \
         VALUES (?1, ?2, '<m1@example.org>', '$label1')",
        rusqlite::params![account.0, inbox.0],
    )?;
    let op = store
        .queue_op(
            account,
            OpKind::Move,
            inbox,
            Some(dest),
            &[OpMessage {
                message_id: id,
                uid: 1,
            }],
            0,
        )?
        .ok_or("queued")?;
    assert!(store.complete_local_move(op)?);
    let hides: Vec<(i64, Option<i64>)> = conn
        .prepare("SELECT folder_id, orphaned_at FROM local_colour_hidden")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    assert_eq!(hides, [(dest.0, None)]);
    // A local account has no sync to owe.
    assert!(store.moved_into_unsynced(account)?.is_empty());
    Ok(())
}
