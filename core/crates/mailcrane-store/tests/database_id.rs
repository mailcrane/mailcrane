//! The id naming a database for the secrets kept outside it (#437).

use mailcrane_store::Store;
use rusqlite::Connection;

type R = Result<(), Box<dyn std::error::Error>>;

fn is_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[test]
fn every_database_gets_an_id_of_its_own() -> R {
    let dir = tempfile::tempdir()?;
    let a = Store::open(dir.path().join("a.db"))?;
    let b = Store::open(dir.path().join("b.db"))?;
    let memory = Store::open_in_memory()?;
    for store in [&a, &b, &memory] {
        assert!(is_id(&store.database_id()?), "128 bits as hex");
        // Made after the change: nothing under the older keys.
        assert!(!store.holds_legacy_keys()?);
    }
    assert_ne!(a.database_id()?, b.database_id()?);
    assert_ne!(a.database_id()?, memory.database_id()?);
    Ok(())
}

/// Not the path, which a move or a restore changes: the copy finds the
/// same secrets.
#[test]
fn the_id_moves_with_the_file() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let id = Store::open(&path)?.database_id()?;
    assert_eq!(Store::open(&path)?.database_id()?, id, "kept on reopen");
    let moved = dir.path().join("elsewhere");
    std::fs::create_dir(&moved)?;
    let copy = moved.join("restored.db");
    std::fs::copy(&path, &copy)?;
    assert_eq!(Store::open(&copy)?.database_id()?, id);
    Ok(())
}

/// A database at the schema before #437: `meta` dropped and the version
/// set back, with `accounts` accounts.
fn from_before(path: &std::path::Path, accounts: usize) -> R {
    drop(Store::open(path)?);
    let db = Connection::open(path)?;
    for i in 0..accounts {
        db.execute(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) \
             VALUES ('A', ?1, 'imap.example.org', 993, 'tls', 'smtp.example.org', 465, 'tls', 'a')",
            [format!("a{i}@example.org")],
        )?;
    }
    db.execute_batch("DROP TRIGGER copy_claims_release; DROP TABLE copy_claims; DROP TABLE headers_owed; DROP TRIGGER correspondents_received_placeholder; ALTER TABLE messages DROP COLUMN unreadable; ALTER TABLE pending_op_messages DROP COLUMN copied_uid; DROP TABLE meta; PRAGMA user_version = 87;")?;
    Ok(())
}

#[test]
fn a_database_upgraded_with_accounts_may_hold_the_older_keys() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    from_before(&path, 2)?;
    let store = Store::open(&path)?;
    assert_eq!(store.schema_version()?, 92);
    assert!(is_id(&store.database_id()?));
    assert!(store.holds_legacy_keys()?);
    Ok(())
}

#[test]
fn a_database_upgraded_without_accounts_holds_none() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    from_before(&path, 0)?;
    let store = Store::open(&path)?;
    assert_eq!(store.schema_version()?, 92);
    assert!(!store.holds_legacy_keys()?);
    Ok(())
}

#[test]
fn there_is_only_ever_one_id() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    drop(Store::open(&path)?);
    let db = Connection::open(&path)?;
    let second = db.execute(
        "INSERT INTO meta (id, database_id, legacy_keys) VALUES (2, 'other', 0)",
        [],
    );
    assert!(second.is_err(), "one row");
    Ok(())
}
