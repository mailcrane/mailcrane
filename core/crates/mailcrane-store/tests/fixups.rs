//! The once-only clean-up of saved JMAP session URLs (#2577).

use mailcrane_store::{NewAccount, Security, Store};
use rusqlite::Connection;

type R = Result<(), Box<dyn std::error::Error>>;

/// Taken by every test here. The rewrite skips an open while another store
/// of this process migrates (#2916), and each test's first open migrates.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn account(store: &Store, n: usize, url: &str) -> Result<(), Box<dyn std::error::Error>> {
    store.insert_jmap_account(
        &NewAccount {
            display_name: "A".into(),
            email: format!("a{n}@example.org"),
            imap_host: String::new(),
            imap_port: 0,
            imap_security: Security::Tls,
            smtp_host: String::new(),
            smtp_port: 0,
            smtp_security: Security::Tls,
            username: "a".into(),
        },
        url,
    )?;
    Ok(())
}

fn urls(path: &std::path::Path) -> Result<Vec<Option<String>>, Box<dyn std::error::Error>> {
    let conn = Connection::open(path)?;
    let mut stmt = conn.prepare("SELECT jmap_session_url FROM accounts ORDER BY id")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// A database that holds credentials in its URLs, as one saved before #2570
/// does: the first open (an upgrade, or the first after this change) drops
/// them and nothing else; an IMAP account is skipped.
fn old_database(path: &std::path::Path) -> R {
    // Opened once with the rows written the way an old build wrote them.
    let store = Store::open(path)?;
    let old = [
        "https://h/session?access_token=old",
        "https://h/jmap?account=1&Token=t&format=json",
        "https://h/jmap/session",
        "https://h/?apikey=k",
        "https://h/session#access_token=x",
        "https://h/jmap/token/session",
        "not a url?token=1",
    ];
    for (n, url) in old.iter().enumerate() {
        account(&store, n, url)?;
    }
    // An IMAP account has no URL.
    store.insert_account(&NewAccount {
        display_name: "B".into(),
        email: "b@example.org".into(),
        imap_host: "i".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "s".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: "b".into(),
    })?;
    drop(store);
    // This database is already marked; clear the mark to see the step run.
    Connection::open(path)?.execute("DELETE FROM one_time_fixups", [])?;
    Ok(())
}

#[test]
fn opening_drops_credentials_from_saved_session_urls_once() -> R {
    let _serial = serial();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    old_database(&path)?;
    drop(Store::open(&path)?);
    // The oracle is written out, not computed.
    assert_eq!(
        urls(&path)?,
        [
            Some("https://h/session".to_owned()),
            Some("https://h/jmap?account=1&format=json".to_owned()),
            Some("https://h/jmap/session".to_owned()),
            Some("https://h/.well-known/jmap".to_owned()),
            Some("https://h/session".to_owned()),
            Some("https://h/jmap/token/session".to_owned()),
            // Does not parse: left as it is.
            Some("not a url?token=1".to_owned()),
            None,
        ]
    );
    // A second open reads no account: a URL put back (as a restored backup
    // would) is not touched, because the step's name is in the table.
    Connection::open(&path)?.execute(
        "UPDATE accounts SET jmap_session_url = 'https://h/session?access_token=again' \
         WHERE email = 'a0@example.org'",
        [],
    )?;
    drop(Store::open(&path)?);
    assert_eq!(
        urls(&path)?[0],
        Some("https://h/session?access_token=again".to_owned())
    );
    let marks: i64 = Connection::open(&path)?.query_row(
        "SELECT count(*) FROM one_time_fixups WHERE name = 'jmap_session_url_credentials'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(marks, 1);
    Ok(())
}

#[test]
fn a_database_with_many_accounts_is_cleaned_in_one_open() -> R {
    let _serial = serial();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    for n in 0..2_000 {
        account(
            &store,
            n,
            &format!("https://h{n}.example/session?token=t{n}&x=1"),
        )?;
    }
    drop(store);
    Connection::open(&path)?.execute("DELETE FROM one_time_fixups", [])?;
    drop(Store::open(&path)?);
    let all = urls(&path)?;
    assert_eq!(all.len(), 2_000);
    assert_eq!(all[7], Some("https://h7.example/session?x=1".to_owned()));
    assert!(all.iter().flatten().all(|u| !u.contains("token")));
    Ok(())
}

/// A clean-up that fails for any reason (a full disk, a read-only file, here
/// a trigger that refuses its mark) does not stop the store from opening: it
/// is rolled back whole and runs again at the next open (#2907 self-review).
#[test]
fn a_failed_clean_up_still_opens_and_runs_again_next_time() -> R {
    let _serial = serial();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    old_database(&path)?;
    Connection::open(&path)?.execute_batch(
        "CREATE TRIGGER refuse_mark BEFORE INSERT ON one_time_fixups \
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    )?;
    let store = Store::open(&path)?;
    assert_eq!(store.list_accounts()?.len(), 8);
    drop(store);
    assert_eq!(
        urls(&path)?[0],
        Some("https://h/session?access_token=old".to_owned()),
        "rolled back whole"
    );
    Connection::open(&path)?.execute_batch("DROP TRIGGER refuse_mark;")?;
    drop(Store::open(&path)?);
    assert_eq!(urls(&path)?[0], Some("https://h/session".to_owned()));
    Ok(())
}

// #2569: a stripped secret leaves the file.

const NEEDLE: &[u8] = b"s3cr3t-pw";

/// Whether the main file or the write-ahead log still holds the needle.
fn holds_needle(path: &std::path::Path) -> Result<bool, Box<dyn std::error::Error>> {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    for file in [path.to_path_buf(), std::path::PathBuf::from(wal)] {
        let bytes = std::fs::read(&file).unwrap_or_default();
        if bytes.windows(NEEDLE.len()).any(|w| w == NEEDLE) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A database that has run every step, then had an account with a password
/// in its address saved and removed, which `SQLite` does not overwrite: the
/// state of one whose password an older build stripped.
fn database_with_a_freed_password(path: &std::path::Path) -> R {
    let store = Store::open(path)?;
    account(&store, 1, "https://jmap.example/session")?;
    account(&store, 2, "https://alice:s3cr3t-pw@jmap.example/session")?;
    drop(store);
    let conn = Connection::open(path)?;
    conn.execute("DELETE FROM accounts WHERE email = 'a2@example.org'", [])?;
    conn.pragma_update(None, "wal_checkpoint", "TRUNCATE")?;
    drop(conn);
    Ok(())
}

fn accounts_checksum(path: &std::path::Path) -> Result<String, Box<dyn std::error::Error>> {
    let conn = Connection::open(path)?;
    Ok(conn.query_row(
        "SELECT count(*) || ':' || coalesce(group_concat(display_name || email || jmap_session_url, '|'), '') \
         FROM (SELECT * FROM accounts ORDER BY id)",
        [],
        |r| r.get(0),
    )?)
}

#[test]
fn opening_rewrites_the_pages_that_held_a_stripped_password_once() -> R {
    let _serial = serial();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    database_with_a_freed_password(&path)?;
    // The oracle only means something while the bytes are there.
    assert!(holds_needle(&path)?, "the setup left no password to find");
    let before = accounts_checksum(&path)?;
    Connection::open(&path)?.execute(
        "DELETE FROM one_time_fixups WHERE name = 'vacuum_after_v72'",
        [],
    )?;

    drop(Store::open(&path)?);

    assert!(!holds_needle(&path)?);
    assert_eq!(accounts_checksum(&path)?, before);
    let marks: i64 = Connection::open(&path)?.query_row(
        "SELECT count(*) FROM one_time_fixups WHERE name = 'vacuum_after_v72'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(marks, 1);

    // A second open does not rewrite again: bytes freed after the first stay.
    let store = Store::open(&path)?;
    account(&store, 3, "https://alice:s3cr3t-pw@jmap.example/session")?;
    drop(store);
    let conn = Connection::open(&path)?;
    conn.execute("DELETE FROM accounts WHERE email = 'a3@example.org'", [])?;
    conn.pragma_update(None, "wal_checkpoint", "TRUNCATE")?;
    drop(conn);
    assert!(holds_needle(&path)?, "the control did not leave the bytes");
    drop(Store::open(&path)?);
    assert!(
        holds_needle(&path)?,
        "the second open rewrote the file again"
    );
    Ok(())
}

#[test]
fn an_old_database_migrates_then_rewrites_its_freed_pages_once() -> R {
    // #2916: a database from before the table of failure times.
    let _serial = serial();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    database_with_a_freed_password(&path)?;
    Connection::open(&path)?.execute_batch(
        "DELETE FROM one_time_fixups WHERE name = 'vacuum_after_v72';
         DROP TABLE one_time_fixup_failures;
         DROP TRIGGER gone_copies_remember;
         DROP TABLE gone_copies;
         ALTER TABLE accounts DROP COLUMN own_domains;
         ALTER TABLE accounts DROP COLUMN outside_note_enabled;
         ALTER TABLE accounts DROP COLUMN reply_all_threshold;
         ALTER TABLE pending_op_messages DROP COLUMN copied_uid;
         DROP TRIGGER copy_claims_release;
         DROP TABLE copy_claims;
         DROP TABLE headers_owed;
         DROP TRIGGER correspondents_received_placeholder;
         ALTER TABLE messages DROP COLUMN unreadable;
         DROP TABLE meta;
         PRAGMA user_version = 84;",
    )?;
    assert!(holds_needle(&path)?, "the setup left no password to find");

    let store = Store::open(&path)?;
    assert_eq!(store.schema_version()?, 92);
    drop(store);

    assert!(!holds_needle(&path)?);
    let conn = Connection::open(&path)?;
    let (marks, failures): (i64, i64) = conn.query_row(
        "SELECT (SELECT count(*) FROM one_time_fixups WHERE name = 'vacuum_after_v72'), \
                (SELECT count(*) FROM one_time_fixup_failures)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!((marks, failures), (1, 0));
    Ok(())
}
