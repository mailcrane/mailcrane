//! Once-only clean-ups of stored values, run when a [`crate::Store`] opens
//! (#2577). A step is named in `one_time_fixups`; it runs only while its
//! name is missing, and writes the name in the transaction that did the work,
//! so it happens once per database, however many stores open it.

use crate::StoreError;
use rusqlite::{Connection, TransactionBehavior};

/// The step that drops a credential from each saved JMAP session URL.
const JMAP_SESSION_URL_CREDENTIALS: &str = "jmap_session_url_credentials";

/// The step that rewrites the pages freed by the clean-ups that stripped a
/// secret from a stored value, so the old bytes leave the file (#2569).
const VACUUM_AFTER_V72: &str = "vacuum_after_v72";

/// Runs every step that has not run on this database. The scrub comes before
/// the rewrite, so one `VACUUM` covers both.
pub(crate) fn run(conn: &mut Connection) -> Result<(), StoreError> {
    scrub_jmap_session_urls(conn)?;
    // A later migration that strips a secret asks for its own rewrite with
    // one more `vacuum_once` line and a new name here.
    vacuum_once(
        conn,
        VACUUM_AFTER_V72,
        free_space(),
        crate::MIGRATION_BUSY_TIMEOUT,
    )
}

/// The free bytes on the volume that holds the database, when known. The
/// standard library has no such call and the workspace has no crate for it
/// (a new one needs the maintainer), so it is not known: a `VACUUM` that finds
/// no room fails with `SQLITE_FULL`, leaves the file as it was, and is tried
/// again at the next open (see [`vacuum_once`]).
fn free_space() -> Option<u64> {
    None
}

/// Rewrites the whole file once, under the name `name` (#2569): `VACUUM`,
/// then an emptied write-ahead log, then the name in `one_time_fixups`, which
/// is written only when both worked. `SQLite` frees the pages of a stripped
/// value without clearing them, and the old text stays in the file and in the
/// log until then.
///
/// Housekeeping, so nothing here stops the open: a file that is busy, full or
/// read-only, or less `room` than the files take (a copy of the database is
/// needed), leaves no name and the next open tries again. An in-memory
/// database has no file and is skipped. Nothing is logged: an error could name
/// a path or a value.
fn vacuum_once(
    conn: &mut Connection,
    name: &str,
    room: Option<u64>,
    wait: std::time::Duration,
) -> Result<(), StoreError> {
    if done(conn, name)? {
        return Ok(());
    }
    let Some(path) = conn
        .path()
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from)
    else {
        return Ok(());
    };
    // One store of this process at a time, as a migration does.
    let _one_at_a_time = crate::MIGRATING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A store opened at the same time may have done it while this one waited
    // (#2917 review): each would rewrite the whole file otherwise.
    if done(conn, name)? {
        return Ok(());
    }
    let mut wal = path.clone().into_os_string();
    wal.push("-wal");
    let size = [path.as_path(), std::path::Path::new(&wal)]
        .iter()
        .map(|p| std::fs::metadata(p).map_or(0, |m| m.len()))
        .sum::<u64>();
    if room.is_some_and(|room| room < size) {
        return Ok(());
    }
    // Other connections wait for the rewrite, and this one for them.
    conn.busy_timeout(wait)?;
    let rewritten = rewrite(conn);
    conn.busy_timeout(crate::BUSY_TIMEOUT)?;
    if rewritten.is_err() {
        return Ok(());
    }
    #[cfg(test)]
    tests::REWRITES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(name.to_owned());
    // A name that can't be written (a full or read-only disk) only means the
    // rewrite runs once more at the next open.
    let _ = conn.execute(
        "INSERT OR IGNORE INTO one_time_fixups (name) VALUES (?1)",
        [name],
    );
    Ok(())
}

/// `VACUUM`, then the log emptied; a reader that still holds a snapshot
/// keeps the log, which is tried once more before it counts as a failure.
fn rewrite(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch("VACUUM")?;
    for _ in 0..2 {
        let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        if busy == 0 {
            return Ok(());
        }
    }
    Err(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
        None,
    ))
}

/// Drops the query parameters that carry a credential, and a fragment, from
/// every saved JMAP session URL (#2577). A URL saved before setup refused
/// them (#2570) could hold `?access_token=...`, in plain text outside the
/// keystore (AGENTS.md §4.3). One transaction; a URL that doesn't parse is
/// left as it is. An account whose server needed the parameter fails its
/// next session fetch as any rejected credential does, which asks to sign in
/// again.
fn scrub_jmap_session_urls(conn: &mut Connection) -> Result<(), StoreError> {
    // A cheap read first: every open after the first stops here without
    // taking the write lock.
    if done(conn, JMAP_SESSION_URL_CREDENTIALS)? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Another store may have finished while this one waited for the lock.
    if done(&tx, JMAP_SESSION_URL_CREDENTIALS)? {
        return Ok(());
    }
    let changed: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, jmap_session_url FROM accounts \
             WHERE jmap_session_url LIKE '%?%' OR jmap_session_url LIKE '%#%'",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        let mut changed = Vec::new();
        for row in rows {
            let (id, url) = row?;
            if let Some(clean) = mailcrane_jmap::session::session_url_without_credentials(&url) {
                changed.push((id, clean));
            }
        }
        changed
    };
    for (id, clean) in &changed {
        tx.execute(
            "UPDATE accounts SET jmap_session_url = ?1 WHERE id = ?2",
            rusqlite::params![clean, id],
        )?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO one_time_fixups (name) VALUES (?1)",
        [JMAP_SESSION_URL_CREDENTIALS],
    )?;
    tx.commit()?;
    Ok(())
}

fn done(conn: &Connection, name: &str) -> Result<bool, StoreError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM one_time_fixups WHERE name = ?1)",
        [name],
        |r| r.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    type R = Result<(), Box<dyn std::error::Error>>;

    /// The name of each rewrite that ran, in this test process.
    pub(super) static REWRITES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    fn file_db(
    ) -> Result<(tempfile::TempDir, std::path::PathBuf, Connection), Box<dyn std::error::Error>>
    {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("m.db");
        let mut conn = Connection::open(&path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        crate::migrate::run(&mut conn, crate::migrate::MIGRATIONS)?;
        Ok((dir, path, conn))
    }

    fn marked(conn: &Connection) -> Result<bool, StoreError> {
        done(conn, "test_rewrite")
    }

    #[test]
    fn a_rewrite_with_less_room_than_the_files_take_is_left_for_the_next_open() -> R {
        let (_dir, _path, mut conn) = file_db()?;
        vacuum_once(
            &mut conn,
            "test_rewrite",
            Some(1),
            Duration::from_millis(50),
        )?;
        assert!(!marked(&conn)?);
        vacuum_once(
            &mut conn,
            "test_rewrite",
            Some(u64::MAX),
            Duration::from_millis(50),
        )?;
        assert!(marked(&conn)?);
        Ok(())
    }

    #[test]
    fn a_rewrite_that_cannot_get_the_lock_leaves_no_name_and_no_error() -> R {
        let (_dir, path, mut conn) = file_db()?;
        let holder = Connection::open(&path)?;
        holder.execute_batch("BEGIN IMMEDIATE")?;
        vacuum_once(&mut conn, "test_rewrite", None, Duration::from_millis(50))?;
        assert!(!marked(&conn)?);
        holder.execute_batch("COMMIT")?;
        vacuum_once(&mut conn, "test_rewrite", None, Duration::from_millis(50))?;
        assert!(marked(&conn)?);
        Ok(())
    }

    #[test]
    fn an_in_memory_database_is_skipped() -> R {
        let mut conn = Connection::open_in_memory()?;
        crate::migrate::run(&mut conn, crate::migrate::MIGRATIONS)?;
        vacuum_once(&mut conn, "test_rewrite", None, Duration::from_millis(50))?;
        assert!(!marked(&conn)?);
        Ok(())
    }

    #[test]
    fn two_stores_opened_together_rewrite_the_file_once() -> R {
        // #2917 review: both passed the first check, then each rewrote the
        // file in turn once it had the lock.
        let name = "test_rewrite_together";
        let (_dir, path, _conn) = file_db()?;
        let waiting = {
            // Both opens reach the lock before either has it.
            let _held = crate::MIGRATING
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let opens: Vec<_> = (0..2)
                .map(|_| {
                    let path = path.clone();
                    std::thread::spawn(move || -> Result<(), String> {
                        let mut conn = Connection::open(path).map_err(|e| e.to_string())?;
                        vacuum_once(&mut conn, name, None, Duration::from_secs(5))
                            .map_err(|e| e.to_string())
                    })
                })
                .collect();
            std::thread::sleep(Duration::from_millis(300));
            opens
        };
        for open in waiting {
            open.join().map_err(|_| "panicked")??;
        }
        let ran = REWRITES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|n| *n == name)
            .count();
        assert_eq!(ran, 1);
        Ok(())
    }
}
