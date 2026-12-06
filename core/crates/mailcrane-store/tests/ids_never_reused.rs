//! Ids that leave the database are never given to another row (#631, #638,
//! #651; docs/decisions/0013-account-ids-never-reused.md): messages, folders,
//! conversations, drafts, outbox entries, rules, queued actions and "back
//! from snooze" notices (#1474).

use mailcrane_store::*;
use rusqlite::Connection;

type R = Result<(), Box<dyn std::error::Error>>;

/// A store file with an account, a folder and a thread to hang rows on.
fn setup() -> Result<(tempfile::TempDir, std::path::PathBuf), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let account = store.insert_account(&NewAccount {
        display_name: "Ann".into(),
        email: "ann@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "ann@example.org".into(),
    })?;
    assert_eq!(account.0, 1, "a new install starts at 1");
    drop(store);
    let conn = Connection::open(&path)?;
    conn.execute_batch(
        "INSERT INTO folders (account_id, remote_name, display_name) VALUES (1, 'INBOX', 'Inbox'); \
         INSERT INTO threads (account_id, subject, last_date) VALUES (1, 's', 1);",
    )?;
    Ok((dir, path))
}

/// Inserts a row into `table` with `values`, deletes it (it is the highest),
/// inserts again, and checks the second id is greater.
fn deleted_top_id_isnt_reused(conn: &Connection, table: &str, columns: &str, values: &str) -> R {
    let insert = format!("INSERT INTO {table} ({columns}) VALUES ({values})");
    conn.execute(&insert, [])?;
    let first = conn.last_insert_rowid();
    conn.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [first])?;
    conn.execute(&insert, [])?;
    let second = conn.last_insert_rowid();
    assert!(second > first, "{table}: {second} reused {first}");
    Ok(())
}

#[test]
fn a_deleted_top_id_is_never_handed_out_again_in_any_table() -> R {
    let (_dir, path) = setup()?;
    let conn = Connection::open(&path)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    deleted_top_id_isnt_reused(
        &conn,
        "messages",
        "folder_id, uid, subject, date, internal_date, size",
        "1, abs(random() % 1000000), 'Hello', 1, 1, 1",
    )?;
    deleted_top_id_isnt_reused(
        &conn,
        "folders",
        "account_id, remote_name, display_name",
        "1, 'F' || abs(random() % 1000000), 'F'",
    )?;
    deleted_top_id_isnt_reused(
        &conn,
        "threads",
        "account_id, subject, last_date",
        "1, 't', 1",
    )?;
    deleted_top_id_isnt_reused(
        &conn,
        "drafts",
        "account_id, message_id_header, updated_at",
        "1, 'd' || abs(random() % 1000000) || '@example.org', 0",
    )?;
    deleted_top_id_isnt_reused(
        &conn,
        "outbox",
        "account_id, raw, envelope_from, envelope_to, message_id_header, next_attempt_at, created_at",
        "1, x'00', 'ann@example.org', 'bob@example.com', 'o@example.org', 0, 0",
    )?;
    deleted_top_id_isnt_reused(&conn, "rules", "account_id, name, position", "1, 'r', 0")?;
    deleted_top_id_isnt_reused(
        &conn,
        "pending_ops",
        "account_id, kind, folder_id, next_attempt_at, created_at",
        "1, 'flag', 1, 0, 0",
    )?;
    // #1474: the app posts a "back from snooze" notice under its id.
    deleted_top_id_isnt_reused(
        &conn,
        "snooze_notices",
        "account_id, message_id_header, woken_at",
        "1, '<s@example.org>', 0",
    )?;
    Ok(())
}

#[test]
fn removing_the_newest_message_through_the_store_never_hands_its_id_to_new_mail() -> R {
    // #631: a refresh deletes a message moved away elsewhere, then stores new
    // mail; the new mail must not take the moved message's id.
    let (_dir, path) = setup()?;
    let store = Store::open(&path)?;
    let folder = FolderId(1);
    let header = |uid: u32| NewMessageHeader {
        folder_id: folder,
        uid,
        message_id_header: Some(format!("m{uid}@example.org")),
        in_reply_to: None,
        references_json: "[]".into(),
        thread_id: None,
        subject: format!("Message {uid}"),
        from_name: None,
        from_addr: Some("bob@example.com".into()),
        to_json: "[]".into(),
        cc_json: "[]".into(),
        date: i64::from(uid),
        internal_date: i64::from(uid),
        size: 10,
        flags: Flags::default(),
        keywords_json: "[]".into(),
        has_attachments: false,
        snippet: String::new(),
        attachment_names: None,
    };
    store.upsert_message_header(&header(1))?;
    let newest = store.upsert_message_header(&header(2))?;
    store.delete_message_row(newest)?;
    let arrived = store.upsert_message_header(&header(3))?;
    assert!(arrived.0 > newest.0, "{arrived:?} reused {newest:?}");
    assert!(store.get_message_header(newest)?.is_none());
    Ok(())
}
