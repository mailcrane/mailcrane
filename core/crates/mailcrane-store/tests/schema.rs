//! Schema shape, migrations and file handling.

use mailcrane_store::{Store, StoreError};
use rusqlite::Connection;

type R = Result<(), Box<dyn std::error::Error>>;

fn names(conn: &Connection, kind: &str) -> Result<Vec<String>, rusqlite::Error> {
    let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_master WHERE type = ?1 AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )?;
    let rows = stmt.query_map([kind], |r| r.get(0))?;
    rows.collect()
}

#[test]
fn every_table_and_index_exists() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    drop(Store::open(&path)?);
    let conn = Connection::open(&path)?;
    assert_eq!(
        names(&conn, "table")?,
        [
            "accounts",
            "attachments",
            // Autocrypt peer state (#528).
            "autocrypt_peers",
            // Blocked senders (#3017).
            "blocked_senders",
            // Destination copies a queued move made or found (#3167).
            "copy_claims",
            "correspondents",
            // A draft's attachments (#975).
            "draft_attachments",
            // Floors of drafts deleted with an upload unfinished (#2205).
            "draft_upload_leftovers",
            "drafts",
            // Held-back flag changes owed a re-read (#708).
            "flags_owed",
            "folders",
            // What deleted messages were, for a day (#2940).
            "gone_copies",
            // Headers a sync couldn't read, owed a re-read (#3214).
            "headers_owed",
            "held_syncs",
            // Rows an IMAP server search stored (#3116).
            "imap_search_rows",
            // Answers to calendar invites (#263).
            "invite_replies",
            // JMAP (M3-04).
            "jmap_emails",
            // JMAP identities (#1661).
            "jmap_identities",
            "jmap_identity_state",
            "jmap_mailboxes",
            "jmap_paging",
            // JMAP push subscriptions (M4-27).
            "jmap_push_subscriptions",
            // Rows a JMAP server search stored (#1572).
            "jmap_search_rows",
            "jmap_state",
            // A colour hidden on one folder's copy only (#1156).
            "local_colour_hidden",
            "local_colour_notice",
            "local_colours",
            "message_bodies",
            "messages",
            // FTS5 search (M4-03) and its shadow tables.
            "messages_fts",
            "messages_fts_config",
            "messages_fts_content",
            "messages_fts_data",
            "messages_fts_docsize",
            "messages_fts_idx",
            // Names the database for the secrets kept outside it (#437).
            "meta",
            // A moved message's body until its new folder syncs (#1457).
            "moved_bodies",
            // A folder a move went to, until its next sync (#1448).
            "moved_into_unsynced",
            // New-mail notifications (M4-05).
            "notified",
            "notify_accounts",
            // When a once-only clean-up last failed (#2916).
            "one_time_fixup_failures",
            // Once-only clean-ups that have run (#2577).
            "one_time_fixups",
            "outbox",
            // A Bcc recipient's own encrypted copy (#527).
            "outbox_bcc_copies",
            // Outbox messages deleted, held for Undo (#1364).
            "outbox_deleted",
            "pending_op_messages",
            "pending_ops",
            // OpenPGP keys (#525).
            "pgp_keys",
            "rule_actions",
            "rule_conditions",
            "rules",
            "rules_seen",
            // Server-side rules (M4-23).
            "server_rules",
            "server_rules_deployed",
            "sign_in_needed",
            // S/MIME certificates, public only (#665).
            "smime_cert_addresses",
            "smime_certs",
            // Snippets still holding HTML tags, to re-derive (#1246).
            "snippet_repairs",
            "snooze_notices",
            "snoozes",
            // Templates and canned replies (#253).
            "templates",
            "thread_keys",
            "threads",
            // Senders whose remote images load without asking (#555).
            "trusted_image_senders"
        ]
    );
    let indexes = names(&conn, "index")?;
    for want in [
        "idx_messages_folder_date",
        "idx_messages_message_id_header",
        "idx_messages_thread_id",
        "idx_pending_ops_account",
        "idx_pending_op_messages_message",
        "idx_notified_at",
        "idx_templates_name",
        "idx_notified_pending",
        "idx_snooze_notices_woken",
        "idx_pgp_keys_account",
        "idx_invite_replies_outbox",
        "idx_outbox_deleted_at",
        "idx_moved_bodies_dest",
        "idx_smime_certs_source",
        "idx_smime_cert_addresses_address",
        // Rebuilt with the rule conditions table (#3017).
        "idx_rule_conditions_rule",
        // What deleted messages were (#2940).
        "idx_gone_copies_folder",
        "idx_gone_copies_gone_at",
        "idx_gone_copies_seq",
    ] {
        assert!(indexes.iter().any(|i| i == want), "missing index {want}");
    }
    Ok(())
}

#[test]
fn no_column_can_hold_a_secret() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    drop(Store::open(&path)?);
    let conn = Connection::open(&path)?;
    for table in names(&conn, "table")? {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get(1))?
            .collect::<Result<_, _>>()?;
        for c in cols {
            for bad in ["password", "passwd", "token", "secret", "credential"] {
                assert!(!c.contains(bad), "{table}.{c} looks like a secret");
            }
        }
    }
    Ok(())
}

#[test]
fn reopen_runs_no_migrations_and_keeps_data() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    assert_eq!(store.schema_version()?, 92);
    drop(store);
    let conn = Connection::open(&path)?;
    conn.execute(
        "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
         smtp_host, smtp_port, smtp_security, username) \
         VALUES ('A','a@example.org','imap.example.org',993,'tls','smtp.example.org',465,'tls','a')",
        [],
    )?;
    drop(conn);
    let store = Store::open(&path)?;
    assert_eq!(store.schema_version()?, 92);
    assert_eq!(store.list_accounts()?.len(), 1);
    Ok(())
}

#[test]
fn newer_schema_is_refused_and_file_untouched() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let conn = Connection::open(&path)?;
    conn.execute_batch("CREATE TABLE keep (x); PRAGMA user_version = 99;")?;
    drop(conn);
    let before = std::fs::read(&path)?;

    let err = Store::open(&path).err();
    assert!(
        matches!(err, Some(StoreError::NewerSchema { found: 99, .. })),
        "{err:?}"
    );
    assert_eq!(std::fs::read(&path)?, before);
    assert!(!dir.path().join("m.db-wal").exists());
    Ok(())
}

#[test]
fn connection_pragmas_are_set() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    drop(Store::open(&path)?);
    let conn = Connection::open(&path)?;
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
    assert_eq!(mode, "wal");
    Ok(())
}

/// Issue #282: a write that finds the database locked by another
/// connection waits, retries, and only then reports a passing local
/// `SQLITE_BUSY`, never a corrupt store.
#[test]
fn a_write_retries_while_another_connection_holds_the_lock() -> R {
    use std::time::Duration;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("busy.db");
    let store = Store::open(&path)?;
    let account = store.insert_account(&mailcrane_store::NewAccount {
        display_name: "Alice".into(),
        email: "alice@example.org".into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: mailcrane_store::Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: mailcrane_store::Security::Tls,
        username: "alice@example.org".into(),
    })?;
    store.set_busy_timeout(Duration::from_millis(50))?;
    let folder = |name: &str| mailcrane_store::NewFolder {
        account_id: account,
        remote_name: name.into(),
        display_name: name.into(),
        delimiter: Some("/".into()),
        role: None,
        uidvalidity: None,
        uidnext: None,
        highestmodseq: None,
        is_subscribed: true,
        selectable: true,
        virtual_role: None,
    };

    // Another connection holds the write lock a little longer than one
    // busy timeout: the retry gets through.
    let hold = |millis: u64| {
        let path = path.clone();
        let (locked_tx, locked) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let conn = Connection::open(&path).expect("open");
            conn.execute_batch("BEGIN IMMEDIATE").expect("lock");
            locked_tx.send(()).expect("send");
            std::thread::sleep(Duration::from_millis(millis));
            conn.execute_batch("COMMIT").expect("unlock");
        });
        locked.recv().expect("locked");
        handle
    };
    let holder = hold(120);
    store.upsert_folders(&[folder("A")])?;
    holder.join().expect("holder");

    // Held past every retry: a busy error, named as such.
    let holder = hold(2_000);
    let error = store
        .upsert_folders(&[folder("B")])
        .expect_err("still locked");
    assert!(error.is_busy(), "{error:?}");
    assert_eq!(error.sqlite_detail(), Some("SQLITE_BUSY"));
    holder.join().expect("holder");
    assert_eq!(store.list_folders(account)?.len(), 1);
    Ok(())
}
