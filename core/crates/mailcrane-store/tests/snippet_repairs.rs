//! The snippet repair queue (#1246): rows synced before #1244 whose snippet
//! is still an HTML document's tags, re-derived a batch at a time.

use mailcrane_store::*;
use rusqlite::Connection;

type R = Result<(), Box<dyn std::error::Error>>;

/// A store file with three messages (ids 1 to 3), all queued; only 1 has
/// a stored body.
fn setup() -> Result<(tempfile::TempDir, std::path::PathBuf), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    store.insert_account(&NewAccount {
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
    drop(store);
    let conn = Connection::open(&path)?;
    conn.execute_batch(
        "INSERT INTO folders (account_id, remote_name, display_name) VALUES (1, 'INBOX', 'Inbox'); \
         INSERT INTO messages (folder_id, uid, subject, date, internal_date, size, snippet) VALUES \
           (1, 1, 's', 1, 1, 1, '<HTML> <BODY> Hello Ann'), \
           (1, 2, 's', 1, 1, 1, '<html><p>Two'), \
           (1, 3, 's', 1, 1, 1, '<body>Three'); \
         UPDATE messages_fts SET body_text = '<html><body>Hello Ann</body></html>' WHERE rowid = 1; \
         UPDATE messages_fts SET body_text = '<html><p>Two' WHERE rowid = 2;          INSERT INTO message_bodies (message_id, raw, fetched_at) VALUES (1, x'00', 1);          INSERT INTO snippet_repairs (message_id) VALUES (1), (2), (3);",
    )?;
    Ok((dir, path))
}

/// A search for `word` in every account.
fn words(word: &str) -> SearchFilter {
    SearchFilter {
        account: None,
        account_name: None,
        folder: None,
        folder_name: None,
        folder_role: None,
        fts: Some(format!("\"{word}\"")),
        unread: false,
        flagged: false,
        has_attachment: false,
        labels: Vec::new(),
        after: None,
        before: None,
        limit: 10,
    }
}

fn queued(path: &std::path::Path) -> Result<Vec<i64>, rusqlite::Error> {
    let conn = Connection::open(path)?;
    let mut stmt = conn.prepare("SELECT message_id FROM snippet_repairs ORDER BY message_id")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    rows.collect()
}

#[test]
fn a_batch_is_the_oldest_queued_rows_up_to_the_limit() -> R {
    let (_dir, path) = setup()?;
    let store = Store::open(&path)?;
    assert_eq!(store.snippet_repair_batch(2)?, [MessageId(1), MessageId(2)]);
    assert_eq!(store.snippet_repair_batch(10)?.len(), 3);
    Ok(())
}

#[test]
fn finishing_writes_the_snippet_and_search_text_and_dequeues() -> R {
    let (_dir, path) = setup()?;
    let store = Store::open(&path)?;
    store.finish_snippet_repair(MessageId(1), Some("Hello Ann"), Some("Hello Ann"))?;
    let header = store.get_message_header(MessageId(1))?.ok_or("message")?;
    assert_eq!(header.details.snippet, "Hello Ann");
    let hits = store.search_messages(&words("body"))?;
    assert!(hits.is_empty(), "the tags aren't indexed any more");
    let hits = store.search_messages(&words("Ann"))?;
    assert_eq!(hits.len(), 1);
    drop(store);
    assert_eq!(queued(&path)?, [2, 3]);
    Ok(())
}

#[test]
fn finishing_without_new_values_keeps_the_row_and_dequeues_it() -> R {
    let (_dir, path) = setup()?;
    let store = Store::open(&path)?;
    store.finish_snippet_repair(MessageId(2), None, None)?;
    let header = store.get_message_header(MessageId(2))?.ok_or("message")?;
    assert_eq!(header.details.snippet, "<html><p>Two");
    drop(store);
    assert_eq!(queued(&path)?, [1, 3]);
    Ok(())
}

#[test]
fn a_message_deleted_while_queued_leaves_the_queue_and_finishing_it_is_harmless() -> R {
    let (_dir, path) = setup()?;
    let store = Store::open(&path)?;
    store.delete_message_row(MessageId(3))?;
    assert_eq!(
        store.snippet_repair_batch(10)?,
        [MessageId(1), MessageId(2)]
    );
    store.finish_snippet_repair(MessageId(3), Some("Three"), Some("Three"))?;
    assert!(store.get_message_header(MessageId(3))?.is_none());
    Ok(())
}

#[test]
fn finishing_a_message_whose_body_was_forgotten_keeps_its_search_text() -> R {
    let (_dir, path) = setup()?;
    let store = Store::open(&path)?;
    store.finish_snippet_repair(MessageId(2), Some("Two"), Some("Two"))?;
    let header = store.get_message_header(MessageId(2))?.ok_or("message")?;
    assert_eq!(header.details.snippet, "Two");
    drop(store);
    let conn = Connection::open(&path)?;
    let text: String = conn.query_row(
        "SELECT body_text FROM messages_fts WHERE rowid = 2",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(text, "<html><p>Two", "no body, so the search text stays");
    drop(conn);
    assert_eq!(queued(&path)?, [1, 3]);
    Ok(())
}
