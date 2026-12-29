//! Messages whose headers a sync couldn't read, owed a re-read (#3214): a
//! completed header FETCH that gave no row for a UID (an envelope or header
//! block the parser skipped, missing fields, or a UID the server left out).
//! The folder's `UIDNEXT` still moves on, so each later sync reads them
//! again, a few at a time, and after the last attempt a placeholder row takes
//! the message's place. See `migrations/0090_headers_owed.sql`.

use super::narrow;
use crate::{FolderId, Store, StoreError};
use rusqlite::params;

/// The one-time step that re-owes every placeholder, followed by the header
/// parser's revision (#3222).
const REREAD_PLACEHOLDERS: &str = "reread_placeholders_r";

/// A UID owed a header read (#3214).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwedHeader {
    /// Its UID in the folder.
    pub uid: u32,
    /// Completed reads that gave no row so far.
    pub attempts: u32,
    /// Owed by a server search's matches only: its row is stored as a search
    /// row (#3116).
    pub by_search: bool,
    /// Unix seconds before which it isn't read again.
    pub next_attempt_at: i64,
}

impl Store {
    /// A completed header read of `folder` gave no row for these UIDs: each
    /// is owed a read on a sync from `retry_at` (unix seconds), with one
    /// attempt counted. A UID owed already keeps its count and its time (two
    /// paths can owe it in one sync), and
    /// is a search row's only while every path that owed it was a search. A
    /// UID with a row already (a placeholder) isn't owed: it is shown.
    pub fn owe_headers(
        &self,
        folder: FolderId,
        uids: &[u32],
        by_search: bool,
        retry_at: i64,
    ) -> Result<(), StoreError> {
        if uids.is_empty() {
            return Ok(());
        }
        let tx = self.write_tx()?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO headers_owed (folder_id, uid, attempts, by_search, next_attempt_at) \
                 SELECT ?1, ?2, 1, ?3, ?4 \
                 WHERE NOT EXISTS (SELECT 1 FROM messages WHERE folder_id = ?1 AND uid = ?2) \
                 ON CONFLICT (folder_id, uid) DO UPDATE SET \
                   by_search = headers_owed.by_search AND excluded.by_search",
            )?;
            for uid in uids {
                insert.execute(params![folder.0, uid, by_search, retry_at])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Every placeholder row, in every folder, is owed a read again at `now`
    /// (unix seconds) with no attempt counted, once for each header parser
    /// `revision` (#3222): a parser fix may read what an older one couldn't.
    /// A placeholder that still can't be read keeps its row after the usual
    /// attempts. A search row's placeholder is owed as one. Returns how many
    /// were owed; zero once this revision has run, after a read that costs
    /// no write lock.
    pub fn reowe_placeholders_once(&self, revision: u32, now: i64) -> Result<usize, StoreError> {
        let name = format!("{REREAD_PLACEHOLDERS}{revision}");
        if self.fixup_done(&name)? {
            return Ok(0);
        }
        let tx = self.write_tx()?;
        // Another store may have done it since the read above.
        let marked = tx.execute(
            "INSERT OR IGNORE INTO one_time_fixups (name) VALUES (?1)",
            [&name],
        )?;
        if marked == 0 {
            return Ok(0);
        }
        let owed = tx.execute(
            "INSERT INTO headers_owed (folder_id, uid, attempts, by_search, next_attempt_at) \
             SELECT m.folder_id, m.uid, 0, \
               EXISTS (SELECT 1 FROM imap_search_rows s WHERE s.message_id = m.id), ?1 \
             FROM messages m WHERE m.unreadable = 1 \
             ON CONFLICT (folder_id, uid) DO UPDATE SET \
               attempts = 0, next_attempt_at = excluded.next_attempt_at",
            [now],
        )?;
        tx.commit()?;
        Ok(owed)
    }

    /// Whether the one-time step `name` has run on this database.
    fn fixup_done(&self, name: &str) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM one_time_fixups WHERE name = ?1)",
            [name],
            |r| r.get(0),
        )?)
    }

    /// Up to `limit` of `folder`'s owed UIDs, newest first, due or not.
    pub fn headers_owed(
        &self,
        folder: FolderId,
        limit: usize,
    ) -> Result<Vec<OwedHeader>, StoreError> {
        self.owed_where(folder, i64::MAX, i64::MAX, limit)
    }

    /// Up to `limit` of `folder`'s owed UIDs due a read at `now` (unix
    /// seconds), newest first. A retry time more than `max_gap` seconds
    /// after `now` can only come from a clock that was ahead when it was
    /// set: that UID is due too, or it would wait as long as the clock was
    /// off (#3219 review).
    pub fn headers_owed_due(
        &self,
        folder: FolderId,
        now: i64,
        max_gap: i64,
        limit: usize,
    ) -> Result<Vec<OwedHeader>, StoreError> {
        self.owed_where(folder, now, now.saturating_add(max_gap.max(0)), limit)
    }

    /// Owed rows whose retry time is at most `now` or after `beyond`.
    fn owed_where(
        &self,
        folder: FolderId,
        now: i64,
        beyond: i64,
        limit: usize,
    ) -> Result<Vec<OwedHeader>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT uid, attempts, by_search, next_attempt_at FROM headers_owed \
             WHERE folder_id = ?1 AND (next_attempt_at <= ?2 OR next_attempt_at > ?3) \
             ORDER BY uid DESC LIMIT ?4",
        )?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = stmt.query_map(params![folder.0, now, beyond, limit], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (uid, attempts, by_search, next_attempt_at) = row?;
            out.push(OwedHeader {
                uid: narrow(uid, "uid")?,
                attempts: narrow(attempts, "attempts")?,
                by_search,
                next_attempt_at,
            });
        }
        Ok(out)
    }

    /// Another completed read gave no row for these owed UIDs: one more
    /// attempt each, and none before `retry_at` (unix seconds). Returns each
    /// one still owed with its new count.
    pub fn headers_still_unreadable(
        &self,
        folder: FolderId,
        uids: &[u32],
        retry_at: i64,
    ) -> Result<Vec<(u32, u32)>, StoreError> {
        let tx = self.write_tx()?;
        let mut out = Vec::with_capacity(uids.len());
        {
            let mut bump = tx.prepare(
                "UPDATE headers_owed SET attempts = attempts + 1, next_attempt_at = ?3 \
                 WHERE folder_id = ?1 AND uid = ?2 RETURNING attempts",
            )?;
            for uid in uids {
                let mut rows = bump.query(params![folder.0, uid, retry_at])?;
                if let Some(r) = rows.next()? {
                    out.push((*uid, narrow(r.get::<_, i64>(0)?, "attempts")?));
                }
            }
        }
        tx.commit()?;
        Ok(out)
    }

    /// These UIDs aren't owed any more: the server no longer lists them.
    pub fn drop_headers_owed(&self, folder: FolderId, uids: &[u32]) -> Result<(), StoreError> {
        if uids.is_empty() {
            return Ok(());
        }
        let tx = self.write_tx()?;
        {
            let mut delete =
                tx.prepare("DELETE FROM headers_owed WHERE folder_id = ?1 AND uid = ?2")?;
            for uid in uids {
                delete.execute(params![folder.0, uid])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The owed `uids` had their last attempt: each gets a placeholder row
    /// (`unreadable`), with no sender, subject or thread, and isn't owed any
    /// more, in one transaction. A UID that has a row by now keeps it. The
    /// placeholder takes the dates of the nearest row below it by UID (else
    /// above it; else `now`), so it sorts where the message arrived rather
    /// than at 1970; it counts as read until its flags are read (the caller
    /// reads them next). One owed by a search only is a search row (#3116).
    /// Returns the UIDs whose placeholders were stored.
    pub fn store_unreadable_placeholders(
        &self,
        folder: FolderId,
        uids: &[u32],
        now: i64,
    ) -> Result<Vec<u32>, StoreError> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let tx = self.write_tx()?;
        let mut stored = Vec::new();
        {
            let mut insert = tx.prepare(
                "INSERT INTO messages (folder_id, uid, subject, date, internal_date, size, seen, \
                 unreadable) \
                 SELECT ?1, ?2, '', COALESCE(below.date, above.date, ?3), \
                   COALESCE(below.internal_date, above.internal_date, ?3), 0, 1, 1 \
                 FROM (SELECT 1) \
                 LEFT JOIN (SELECT date, internal_date FROM messages \
                   WHERE folder_id = ?1 AND uid < ?2 AND unreadable = 0 \
                   ORDER BY uid DESC LIMIT 1) below \
                 LEFT JOIN (SELECT date, internal_date FROM messages \
                   WHERE folder_id = ?1 AND uid > ?2 AND unreadable = 0 \
                   ORDER BY uid LIMIT 1) above \
                 WHERE NOT EXISTS (SELECT 1 FROM messages WHERE folder_id = ?1 AND uid = ?2) \
                 RETURNING id",
            )?;
            let mut search = tx.prepare(
                "INSERT OR IGNORE INTO imap_search_rows (message_id) \
                 SELECT ?3 FROM headers_owed \
                 WHERE folder_id = ?1 AND uid = ?2 AND by_search = 1",
            )?;
            let mut delete =
                tx.prepare("DELETE FROM headers_owed WHERE folder_id = ?1 AND uid = ?2")?;
            for uid in uids {
                let id: Option<i64> = {
                    let mut rows = insert.query(params![folder.0, uid, now])?;
                    rows.next()?.map(|r| r.get(0)).transpose()?
                };
                if let Some(id) = id {
                    search.execute(params![folder.0, uid, id])?;
                    stored.push(*uid);
                }
                delete.execute(params![folder.0, uid])?;
            }
        }
        tx.commit()?;
        Ok(stored)
    }
}
