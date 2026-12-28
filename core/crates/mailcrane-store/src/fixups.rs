//! Once-only clean-ups of stored values, run when a [`crate::Store`] opens
//! (#2577). A step is named in `one_time_fixups`; it runs only while its
//! name is missing, and writes the name in the transaction that did the work,
//! so it happens once per database, however many stores open it.

use crate::StoreError;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

/// The step that drops a credential from each saved JMAP session URL.
const JMAP_SESSION_URL_CREDENTIALS: &str = "jmap_session_url_credentials";

/// The step that rewrites the pages freed by the clean-ups that stripped a
/// secret from a stored value, so the old bytes leave the file (#2569).
const VACUUM_AFTER_V72: &str = "vacuum_after_v72";

/// How long the rewrite waits after a failure before it tries again
/// (#2916): a nearly full disk can stay full for days, and each try rewrites
/// the whole file.
const VACUUM_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(3 * 24 * 60 * 60);

/// Runs every step that has not run on this database, at `now` (seconds
/// since the Unix epoch). The scrub comes before the rewrite, so one `VACUUM`
/// covers both.
pub(crate) fn run(conn: &mut Connection, now: i64) -> Result<(), StoreError> {
    scrub_jmap_session_urls(conn)?;
    // A later migration that strips a secret asks for its own rewrite with
    // one more `vacuum_once` line and a new name here.
    vacuum_once(conn, VACUUM_AFTER_V72, free_space(), now)
}

/// The free bytes on the volume that holds the database, when known. The
/// standard library has no such call and the workspace has no crate for it
/// (a new one needs the maintainer), so it is not known: a `VACUUM` that finds
/// no room fails with `SQLITE_FULL`, leaves the file as it was, and is tried
/// again after [`VACUUM_RETRY_AFTER`] (see [`vacuum_once`]).
fn free_space() -> Option<u64> {
    None
}

/// Rewrites the whole file once, under the name `name` (#2569): `VACUUM`
/// (then `name` plus [`VACUUMED`] in `one_time_fixups`), then an emptied
/// write-ahead log (then `name`). `SQLite` frees the pages of a stripped value
/// without clearing them, and the old text stays in the file and in the log
/// until then.
///
/// Housekeeping, so nothing here stops the open, nor waits for another
/// connection's lock: a failure leaves no name. Less `room` than the files
/// take (a copy of the database is needed), or a `VACUUM` that failed after
/// it started (a full disk, an I/O error, a corrupt page), also writes its
/// time `now` in `one_time_fixup_failures`, and the step is not tried again
/// for [`VACUUM_RETRY_AFTER`] (#2916): each try rewrites the whole file. A
/// `VACUUM` that couldn't start (a busy, locked or read-only file) costs no
/// rewrite, so the step stays due at the next open: a back-off would keep
/// the stripped secrets in the file for days (#3118 review, AGENTS.md §4.3).
/// A log a reader still holds after a `VACUUM` that worked is emptied at a
/// later open, without a second `VACUUM`. A store of this process that is
/// migrating or rewriting makes this one skip the step, not wait. An in-memory database
/// has no file and is skipped. Nothing is logged: an error could name a path
/// or a value.
fn vacuum_once(
    conn: &mut Connection,
    name: &str,
    room: Option<u64>,
    now: i64,
) -> Result<(), StoreError> {
    // Two small reads on every open after the first: no file is scanned.
    if !due(conn, name, now)? || file_of(conn).is_none() {
        return Ok(());
    }
    // One store of this process at a time; the others don't wait for it
    // (#2916): the next open does it if this one doesn't.
    let _one_at_a_time = match crate::MIGRATING.try_lock() {
        Ok(held) => held,
        Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return Ok(()),
    };
    vacuum_locked(conn, name, room, now)
}

/// [`vacuum_once`] once this store holds `MIGRATING`.
fn vacuum_locked(
    conn: &mut Connection,
    name: &str,
    room: Option<u64>,
    now: i64,
) -> Result<(), StoreError> {
    // A store opened at the same time may have done it, or failed, before
    // this one got the lock (#2917 review): each would rewrite the whole file
    // otherwise.
    if !due(conn, name, now)? {
        return Ok(());
    }
    let Some(path) = file_of(conn) else {
        return Ok(());
    };
    let mut wal = path.clone().into_os_string();
    wal.push("-wal");
    let size = [path.as_path(), std::path::Path::new(&wal)]
        .iter()
        .map(|p| std::fs::metadata(p).map_or(0, |m| m.len()))
        .sum::<u64>();
    let vacuumed = format!("{name}{VACUUMED}");
    if !done(conn, &vacuumed)? {
        let failed = if room.is_some_and(|room| room < size) {
            Some(true)
        } else {
            without_waiting(conn, |c| c.execute_batch("VACUUM"))?
                .err()
                .map(|e| backs_off(&e))
        };
        match failed {
            None => {}
            Some(true) => {
                // A time that can't be written (a full or read-only disk)
                // only means the step is tried again at the next open.
                let _ = conn.execute(
                    "INSERT OR REPLACE INTO one_time_fixup_failures (name, failed_at) VALUES (?1, ?2)",
                    rusqlite::params![name, now],
                );
                return Ok(());
            }
            // Due again at the next open (#3118 review).
            Some(false) => return Ok(()),
        }
        #[cfg(test)]
        tests::REWRITES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(name.to_owned());
        // A name that can't be written only means the rewrite runs once more.
        let _ = mark_done(conn, &vacuumed);
    }
    // The log still holds the old pages until it is emptied; a reader's
    // snapshot keeps it, and a later open tries again (#3118 self-review).
    if without_waiting(conn, empty_log)? {
        let _ = mark_done(conn, name);
    }
    Ok(())
}

/// Runs `step` with no wait for another connection's lock (#2916): a busy
/// file is tried at the next open, and a wait would stall every open while
/// another connection writes (#3118 self-review). The usual wait is back
/// afterwards, whatever `step` returned, so the names written after it, and
/// the store's own writes, wait as usual (#3118 self-review).
fn without_waiting<T>(
    conn: &Connection,
    step: impl FnOnce(&Connection) -> T,
) -> Result<T, rusqlite::Error> {
    conn.busy_timeout(std::time::Duration::ZERO)?;
    let done = step(conn);
    conn.busy_timeout(crate::BUSY_TIMEOUT)?;
    Ok(done)
}

/// The suffix of the name a `VACUUM` that worked writes, so that a log a
/// reader kept is emptied later without a second `VACUUM`.
const VACUUMED: &str = ":vacuumed";

/// Whether a failed `VACUUM` waits [`VACUUM_RETRY_AFTER`]: every failure
/// but those that stop it before it starts (a busy, locked or read-only
/// file), since the others may come after it read or copied the whole file
/// (#3118 self-review).
fn backs_off(e: &rusqlite::Error) -> bool {
    !matches!(
        e.sqlite_error_code(),
        Some(
            rusqlite::ErrorCode::DatabaseBusy
                | rusqlite::ErrorCode::DatabaseLocked
                | rusqlite::ErrorCode::ReadOnly
        )
    )
}

/// The file behind `conn`; `None` in memory.
fn file_of(conn: &Connection) -> Option<std::path::PathBuf> {
    conn.path()
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from)
}

/// Whether the rewrite `name` is still to do and not waiting after a failure
/// (#2916). A failure later than `now` (a clock set back) has expired, so it
/// can't put the step off for years.
fn due(conn: &Connection, name: &str, now: i64) -> Result<bool, StoreError> {
    if done(conn, name)? {
        return Ok(false);
    }
    let failed_at: Option<i64> = conn
        .query_row(
            "SELECT failed_at FROM one_time_fixup_failures WHERE name = ?1",
            [name],
            |r| r.get(0),
        )
        .optional()?;
    let wait = i64::try_from(VACUUM_RETRY_AFTER.as_secs()).unwrap_or(i64::MAX);
    Ok(failed_at.is_none_or(|at| at > now || now.saturating_sub(at) > wait))
}

/// Writes the name of a step that worked, and forgets its last failure and
/// its [`VACUUMED`] name, which only a step half done needs.
fn mark_done(conn: &mut Connection, name: &str) -> Result<(), rusqlite::Error> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT OR IGNORE INTO one_time_fixups (name) VALUES (?1)",
        [name],
    )?;
    tx.execute(
        "DELETE FROM one_time_fixups WHERE name = ?1",
        [format!("{name}{VACUUMED}")],
    )?;
    tx.execute(
        "DELETE FROM one_time_fixup_failures WHERE name = ?1",
        [name],
    )?;
    tx.commit()
}

/// Empties the write-ahead log; false while a reader still holds a
/// snapshot in it, or on any error.
fn empty_log(conn: &Connection) -> bool {
    matches!(
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r
            .get::<_, i64>(0)),
        Ok(0)
    )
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
    use std::time::{Duration, Instant};

    type R = Result<(), Box<dyn std::error::Error>>;

    /// The name of each rewrite that ran, in this test process.
    pub(super) static REWRITES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    const NAME: &str = "test_rewrite";

    /// A time chosen by the test, in seconds since the Unix epoch.
    const T: i64 = 1_800_000_000;
    const DAY: i64 = 24 * 60 * 60;

    const NEEDLE: &[u8] = b"fixup-2916-s3cr3t";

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

    /// Leaves the needle in a freed cell of the file, which only a rewrite
    /// clears: the oracle that a rewrite ran, read from the file itself.
    fn free_a_needle(conn: &Connection) -> R {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS t (x TEXT);
             INSERT INTO t VALUES ('kept'), ('fixup-2916-s3cr3t');
             DELETE FROM t WHERE x <> 'kept';",
        )?;
        let _: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        Ok(())
    }

    /// Whether the main file or the write-ahead log still holds the needle.
    fn holds_needle(path: &std::path::Path) -> bool {
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        [path.to_path_buf(), std::path::PathBuf::from(wal)]
            .iter()
            .any(|file| {
                std::fs::read(file)
                    .unwrap_or_default()
                    .windows(NEEDLE.len())
                    .any(|w| w == NEEDLE)
            })
    }

    fn marked(conn: &Connection) -> Result<bool, StoreError> {
        done(conn, NAME)
    }

    fn failed_at(conn: &Connection) -> Result<Option<i64>, rusqlite::Error> {
        conn.query_row(
            "SELECT failed_at FROM one_time_fixup_failures WHERE name = ?1",
            [NAME],
            |r| r.get(0),
        )
        .optional()
    }

    fn busy_timeout(conn: &Connection) -> Result<i64, rusqlite::Error> {
        conn.query_row("PRAGMA busy_timeout", [], |r| r.get(0))
    }

    fn back_off() -> Result<i64, std::num::TryFromIntError> {
        i64::try_from(VACUUM_RETRY_AFTER.as_secs())
    }

    #[test]
    fn a_failed_rewrite_is_not_tried_again_until_the_back_off_has_passed() -> R {
        // #2916: it was tried again at every open, a whole-file rewrite each
        // time on a disk that stays full.
        let (_dir, path, mut conn) = file_db()?;
        free_a_needle(&conn)?;
        assert!(holds_needle(&path), "the setup left no needle");

        // Less room than the files take: a failure, with its time.
        vacuum_locked(&mut conn, NAME, Some(1), T)?;
        assert!(!marked(&conn)?);
        assert_eq!(failed_at(&conn)?, Some(T));
        assert!(holds_needle(&path));

        // A day later, with room: nothing runs.
        vacuum_once(&mut conn, NAME, None, T + DAY)?;
        vacuum_locked(&mut conn, NAME, None, T + DAY)?;
        vacuum_locked(&mut conn, NAME, None, T + back_off()?)?;
        assert!(holds_needle(&path), "rewritten inside the back-off");
        assert!(!marked(&conn)?);
        assert_eq!(failed_at(&conn)?, Some(T));

        // Once it has passed: rewritten, marked, the failure forgotten.
        vacuum_locked(&mut conn, NAME, None, T + back_off()? + 1)?;
        assert!(!holds_needle(&path), "not rewritten after the back-off");
        assert!(marked(&conn)?);
        assert_eq!(failed_at(&conn)?, None);

        // Done: later calls do nothing, a leftover failure row included.
        conn.execute(
            "INSERT INTO one_time_fixup_failures (name, failed_at) VALUES (?1, 0)",
            [NAME],
        )?;
        free_a_needle(&conn)?;
        vacuum_locked(&mut conn, NAME, None, T + 30 * DAY)?;
        assert!(holds_needle(&path), "rewritten again once done");
        Ok(())
    }

    #[test]
    fn a_failure_time_after_now_has_expired() -> R {
        // A clock set back must not put the step off for years.
        let (_dir, path, mut conn) = file_db()?;
        free_a_needle(&conn)?;
        conn.execute(
            "INSERT INTO one_time_fixup_failures (name, failed_at) VALUES (?1, ?2)",
            rusqlite::params![NAME, T + 1000 * DAY],
        )?;
        vacuum_locked(&mut conn, NAME, None, T)?;
        assert!(!holds_needle(&path));
        assert!(marked(&conn)?);
        assert_eq!(failed_at(&conn)?, None);
        Ok(())
    }

    #[test]
    fn a_busy_file_is_left_at_once_and_stays_due() -> R {
        // #2916: the step waited up to the migration's 600 s for the write
        // lock. It doesn't wait at all now: a wait would stall every open
        // while another connection writes (#3118 self-review). A busy file
        // costs no rewrite, so it records no failure and is tried at the next
        // open (#3118 review): a back-off keeps the stripped secrets for days.
        let (_dir, path, mut conn) = file_db()?;
        let holder = Connection::open(&path)?;
        holder.execute_batch("BEGIN IMMEDIATE")?;
        let started = Instant::now();
        vacuum_locked(&mut conn, NAME, None, T)?;
        let took = started.elapsed();
        holder.execute_batch("COMMIT")?;
        assert!(took < Duration::from_secs(2), "took {took:?}");
        assert!(!marked(&conn)?);
        assert_eq!(failed_at(&conn)?, None);
        assert!(due(&conn, NAME, T + 1)?, "not due at the next open");
        assert_eq!(busy_timeout(&conn)?, 5000, "the usual wait isn't back");
        // And the next open does it.
        vacuum_locked(&mut conn, NAME, None, T + 1)?;
        assert!(marked(&conn)?);
        Ok(())
    }

    #[test]
    fn a_log_a_reader_holds_is_emptied_later_without_a_second_vacuum() -> R {
        // #3118 self-review: a reader's snapshot kept the log busy after a
        // `VACUUM` that worked, and every open rewrote the whole file again.
        let (_dir, path, mut conn) = file_db()?;
        free_a_needle(&conn)?;
        let reader = Connection::open(&path)?;
        reader.execute_batch("BEGIN")?;
        let _: i64 = reader.query_row("SELECT count(*) FROM t", [], |r| r.get(0))?;
        // Its own name: REWRITES is shared with the tests running alongside.
        const N: &str = "reader_snapshot_rewrite";
        let ran = || {
            REWRITES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|n| *n == N)
                .count()
        };
        vacuum_locked(&mut conn, N, None, T)?;
        assert_eq!(ran(), 1);
        assert!(!done(&conn, N)?, "marked with the log still full");
        // Another open while the reader still holds it: no second `VACUUM`.
        vacuum_locked(&mut conn, N, None, T + 1)?;
        assert_eq!(ran(), 1, "vacuumed again");
        assert!(!done(&conn, N)?);
        // Once the reader is done, the next open empties the log.
        reader.execute_batch("COMMIT")?;
        drop(reader);
        vacuum_locked(&mut conn, N, None, T + 2)?;
        assert_eq!(ran(), 1, "vacuumed again");
        assert!(done(&conn, N)?);
        assert!(!holds_needle(&path), "the needle is still in a file");
        assert!(
            !done(&conn, &format!("{N}{VACUUMED}"))?,
            "the half-done name stayed"
        );
        assert_eq!(busy_timeout(&conn)?, 5000, "the usual wait isn't back");
        Ok(())
    }

    #[test]
    fn only_a_vacuum_that_could_not_start_is_tried_at_the_next_open() {
        let err = |code| rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
        assert!(backs_off(&err(rusqlite::ffi::SQLITE_FULL)));
        assert!(backs_off(&err(rusqlite::ffi::SQLITE_IOERR)));
        // After a read of the whole file (#3118 self-review).
        assert!(backs_off(&err(rusqlite::ffi::SQLITE_CORRUPT)));
        assert!(backs_off(&err(rusqlite::ffi::SQLITE_NOMEM)));
        // Before it starts.
        assert!(!backs_off(&err(rusqlite::ffi::SQLITE_BUSY)));
        assert!(!backs_off(&err(rusqlite::ffi::SQLITE_LOCKED)));
        assert!(!backs_off(&err(rusqlite::ffi::SQLITE_READONLY)));
    }

    #[test]
    fn another_store_holding_the_lock_makes_the_step_skip_without_waiting() -> R {
        // #2916: it waited for the lock, as long as a migration takes.
        let (_dir, path, conn) = file_db()?;
        let held = crate::MIGRATING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let other = std::thread::spawn(move || -> Result<Duration, String> {
            let mut conn = Connection::open(path).map_err(|e| e.to_string())?;
            let started = Instant::now();
            vacuum_once(&mut conn, NAME, Some(1), T).map_err(|e| e.to_string())?;
            Ok(started.elapsed())
        });
        // Joined after a while with the lock still held: a wait would last
        // until it is let go, below.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !other.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let finished = other.is_finished();
        drop(held);
        let took = other.join().map_err(|_| "panicked")??;
        assert!(finished, "waited for the lock");
        assert!(took < Duration::from_secs(5), "took {took:?}");
        // Skipped, not failed: no name, no failure time.
        assert!(!marked(&conn)?);
        assert_eq!(failed_at(&conn)?, None);
        Ok(())
    }

    #[test]
    fn a_read_only_file_neither_fails_nor_writes() -> R {
        let (_dir, path, conn) = file_db()?;
        let mut read_only =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        vacuum_locked(&mut read_only, NAME, Some(1), T)?;
        vacuum_locked(&mut read_only, NAME, None, T)?;
        assert!(!marked(&conn)?);
        assert_eq!(failed_at(&conn)?, None);
        Ok(())
    }

    #[test]
    fn an_in_memory_database_is_skipped() -> R {
        let mut conn = Connection::open_in_memory()?;
        crate::migrate::run(&mut conn, crate::migrate::MIGRATIONS)?;
        vacuum_once(&mut conn, NAME, Some(1), T)?;
        vacuum_once(&mut conn, NAME, None, T)?;
        assert!(!marked(&conn)?);
        assert_eq!(failed_at(&conn)?, None);
        Ok(())
    }

    #[test]
    fn two_stores_opened_together_rewrite_the_file_at_most_once() -> R {
        // #2917 review: both passed the first check, then each rewrote the
        // file in turn once it had the lock. Now the second skips, or finds
        // the name once the first is done.
        let name = "test_rewrite_together";
        // `conn` stays idle while the threads run: a read here would keep
        // the log from being emptied below.
        let (_dir, path, mut conn) = file_db()?;
        let opens: Vec<_> = (0..2)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || -> Result<(), String> {
                    let mut conn = Connection::open(path).map_err(|e| e.to_string())?;
                    vacuum_once(&mut conn, name, None, T).map_err(|e| e.to_string())
                })
            })
            .collect();
        for open in opens {
            open.join().map_err(|_| "panicked")??;
        }
        let ran = || {
            REWRITES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .filter(|n| *n == name)
                .count()
        };
        // At most one, not exactly one: a store of another test in this
        // process may hold `MIGRATING`, and then both threads skip (#3225).
        let together = ran();
        assert!(together <= 1, "rewrote {together} times");
        // A rewrite that ran doesn't mean the name is written: the other
        // thread's reads can keep the log, which a later open then empties
        // (#3225). That open, with no other connection left: the name, and
        // no second rewrite. `vacuum_locked`, not `vacuum_once`, so a store
        // of another test holding `MIGRATING` can't make it skip.
        vacuum_locked(&mut conn, name, None, T)?;
        assert_eq!(ran(), 1, "rewrote {} times", ran());
        assert!(done(&conn, name)?, "the log was not emptied");
        assert!(
            !done(&conn, &format!("{name}{VACUUMED}"))?,
            "the half-done name stayed"
        );
        Ok(())
    }
}
