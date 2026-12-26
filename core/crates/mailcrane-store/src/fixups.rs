//! Once-only clean-ups of stored values, run when a [`crate::Store`] opens
//! (#2577). A step is named in `one_time_fixups`; it runs only while its
//! name is missing, and writes the name in the transaction that did the work,
//! so it happens once per database, however many stores open it.

use crate::StoreError;
use rusqlite::{Connection, TransactionBehavior};

/// The step that drops a credential from each saved JMAP session URL.
const JMAP_SESSION_URL_CREDENTIALS: &str = "jmap_session_url_credentials";

/// Runs every step that has not run on this database.
pub(crate) fn run(conn: &mut Connection) -> Result<(), StoreError> {
    scrub_jmap_session_urls(conn)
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
