//! A byte budget for the search text of an account (#2124).
//!
//! `messages.text_bytes` is the UTF-8 length of the row's
//! `messages_fts.body_text`; every writer of that text sets it in the same
//! transaction ([`set_text_bytes`]). The account's total is a sum over its
//! rows, never a counter kept elsewhere, so a deleted or replaced row takes
//! its bytes with it. [`Store::enforce_text_budget`] blanks the text of the
//! oldest rows while the total is over a budget and marks them
//! `text_dropped`: their subject, sender, recipients and attachment names
//! stay searched, and no body is deleted.

use super::narrow;
use crate::{AccountId, FolderId, MessageId, Store, StoreError};
use rusqlite::{params, Connection};

/// Rows dropped in one transaction, so a foreground write is never blocked
/// for a whole drop.
const DROP_CHUNK: usize = 500;

/// Records that row `id`'s search text is now `bytes` long (the UTF-8 length
/// of what was just written to `messages_fts.body_text`), and that it isn't
/// dropped any more: text was written, so none is missing. Call it in the
/// transaction that writes the text.
pub(super) fn set_text_bytes(
    conn: &Connection,
    id: MessageId,
    bytes: usize,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE messages SET text_bytes = ?2, text_dropped = 0 WHERE id = ?1",
        params![id.0, i64::try_from(bytes).unwrap_or(i64::MAX)],
    )?;
    Ok(())
}

/// The ids of an account's folders, as a SQL subquery on `?1`.
const ACCOUNT_FOLDERS: &str = "SELECT f.id FROM folders f JOIN accounts a ON a.id = f.account_id \
     WHERE f.account_id = ?1 AND a.local_only = 0";

impl Store {
    /// The bytes of body text indexed for `account`: the sum of
    /// `messages.text_bytes` of its rows (a local-only account has none that
    /// count: it is never enforced).
    pub fn indexed_text_bytes(&self, account: AccountId) -> Result<u64, StoreError> {
        text_sum(&self.conn, account)
    }

    /// The `internal_date` of the oldest message of `account` with indexed
    /// body text, or `None` when there is none.
    pub fn oldest_indexed_date(&self, account: AccountId) -> Result<Option<i64>, StoreError> {
        Ok(self.conn.query_row(
            &format!(
                "SELECT min(internal_date) FROM messages \
                 WHERE text_bytes > 0 AND folder_id IN ({ACCOUNT_FOLDERS})"
            ),
            params![account.0],
            |r| r.get(0),
        )?)
    }

    /// Drops the search text of `account`'s oldest messages (by
    /// `internal_date`, ties by lower id first) while the text indexed for it
    /// is over `budget` bytes, so the total ends at most `budget`. A dropped
    /// row keeps its subject, sender, recipients and attachment names in the
    /// index and its downloaded body; its `text_bytes` is 0 and `text_dropped`
    /// 1, and `text_state` 3 if no body is downloaded (so no job indexes it
    /// again). Works in chunks of 500 rows, one transaction each
    /// ([`Store::enforce_text_budget_chunk`]). Returns how many rows it
    /// dropped; a second call drops none. A local-only account is never
    /// touched.
    pub fn enforce_text_budget(&self, account: AccountId, budget: u64) -> Result<u64, StoreError> {
        let mut dropped = 0u64;
        loop {
            match self.enforce_text_budget_chunk(account, budget)? {
                0 => return Ok(dropped),
                n => dropped = dropped.saturating_add(n),
            }
        }
    }

    /// One step of [`Store::enforce_text_budget`]: drops the text of at most
    /// 500 of the oldest rows, in one transaction, and returns how many it
    /// dropped (0 once `account` is within `budget`). A background job calls
    /// it once per pass, so it can stop or give way between two (#2891
    /// review).
    pub fn enforce_text_budget_chunk(
        &self,
        account: AccountId,
        budget: u64,
    ) -> Result<u64, StoreError> {
        let tx = self.write_tx()?;
        // The sum is read inside the transaction: a run that overlaps this
        // one has finished or not started, never half done.
        let over = text_sum(&tx, account)?.saturating_sub(budget);
        if over == 0 {
            return Ok(0);
        }
        let mut oldest = tx.prepare(&format!(
            "SELECT id, text_bytes FROM messages \
             WHERE text_bytes > 0 AND folder_id IN ({ACCOUNT_FOLDERS}) \
             ORDER BY internal_date, id LIMIT {DROP_CHUNK}"
        ))?;
        let mut rows = oldest.query(params![account.0])?;
        let mut ids: Vec<i64> = Vec::new();
        let mut freed = 0u64;
        while let Some(r) = rows.next()? {
            ids.push(r.get(0)?);
            freed = freed.saturating_add(narrow(r.get::<_, i64>(1)?, "text_bytes")?);
            if freed >= over {
                break;
            }
        }
        drop(rows);
        drop(oldest);
        if ids.is_empty() {
            return Ok(0);
        }
        let list = id_list(&ids);
        tx.execute(
            &format!("UPDATE messages_fts SET body_text = '' WHERE rowid IN ({list})"),
            [],
        )?;
        tx.execute(
            &format!(
                "UPDATE messages SET text_bytes = 0, text_dropped = 1, \
                 text_state = CASE WHEN body_state = 'none' THEN 3 ELSE text_state END \
                 WHERE id IN ({list})"
            ),
            [],
        )?;
        tx.commit()?;
        Ok(u64::try_from(ids.len()).unwrap_or(u64::MAX))
    }

    /// The `internal_date` of each of `ids` that still exists, as
    /// `(id, internal_date)`, in no particular order.
    pub fn internal_dates(&self, ids: &[MessageId]) -> Result<Vec<(MessageId, i64)>, StoreError> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(DROP_CHUNK) {
            let list = id_list(&chunk.iter().map(|id| id.0).collect::<Vec<_>>());
            let mut stmt = self.conn.prepare(&format!(
                "SELECT id, internal_date FROM messages WHERE id IN ({list})"
            ))?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                out.push((MessageId(r.get(0)?), r.get(1)?));
            }
        }
        Ok(out)
    }

    /// The bytes of the database file that hold data:
    /// `(page_count - freelist_count) * page_size`. Blanking text frees
    /// pages for reuse but never shrinks the file, so this, not the file
    /// size, is what the budget's measurement reads (#2124).
    pub fn used_database_bytes(&self) -> Result<u64, StoreError> {
        let pragma = |name: &'static str| -> Result<u64, StoreError> {
            let v: i64 = self
                .conn
                .query_row(&format!("PRAGMA {name}"), [], |r| r.get(0))?;
            narrow(v, "pragma")
        };
        let pages = pragma("page_count")?.saturating_sub(pragma("freelist_count")?);
        Ok(pages.saturating_mul(pragma("page_size")?))
    }

    /// Marks `ids` of `folder` as left out of the text index because the
    /// account is over its budget: `text_state` 3 (no job takes them up
    /// again) and `text_dropped` 1. Only rows still not searched
    /// (`text_state` 0) with no body downloaded; others are left alone.
    /// Returns how many rows changed.
    pub fn mark_text_over_budget(
        &self,
        folder: FolderId,
        ids: &[MessageId],
    ) -> Result<usize, StoreError> {
        let tx = self.write_tx()?;
        let mut changed = 0;
        for chunk in ids.chunks(DROP_CHUNK) {
            let list = id_list(&chunk.iter().map(|id| id.0).collect::<Vec<_>>());
            changed += tx.execute(
                &format!(
                    "UPDATE messages SET text_state = 3, text_dropped = 1 \
                     WHERE folder_id = ?1 AND id IN ({list}) \
                     AND text_state = 0 AND body_state = 'none'"
                ),
                params![folder.0],
            )?;
        }
        tx.commit()?;
        Ok(changed)
    }
}

/// The sum of `text_bytes` over `account`'s rows.
fn text_sum(conn: &Connection, account: AccountId) -> Result<u64, StoreError> {
    let sum: i64 = conn.query_row(
        &format!(
            "SELECT coalesce(sum(text_bytes), 0) FROM messages \
             WHERE text_bytes > 0 AND folder_id IN ({ACCOUNT_FOLDERS})"
        ),
        params![account.0],
        |r| r.get(0),
    )?;
    narrow(sum, "text_bytes")
}

/// Row ids as a comma list for `IN (...)`: numbers only, so nothing to quote.
fn id_list(ids: &[i64]) -> String {
    ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
}
