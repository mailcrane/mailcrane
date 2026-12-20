//! Flag changes a sync couldn't take, and the re-read they are owed (#708): a
//! change held back for a queued action, or (IMAP) a FETCH response that
//! couldn't be read (#971). IMAP owes it at once (#961, #971); JMAP once its
//! state moves on. `held_syncs` counts only JMAP's waiting now (`jmap:<id>`). See `migrations/0028_flags_owed.sql`.

use super::{narrow, HAS_QUEUED_OP};
use crate::{AccountId, FolderId, MessageId, Store, StoreError};
use rusqlite::params;

impl Store {
    /// One more sync of `scope` (`folder:<id>` or `jmap:<id>`) held something
    /// back. Returns how many in a row, and since when (Unix seconds).
    pub fn note_held_sync(&self, scope: &str, now: i64) -> Result<(u32, i64), StoreError> {
        let tx = self.write_tx()?;
        tx.execute(
            "INSERT INTO held_syncs (scope, count, since) VALUES (?1, 1, ?2) \
             ON CONFLICT(scope) DO UPDATE SET count = count + 1",
            params![scope, now],
        )?;
        let (count, since): (i64, i64) = tx.query_row(
            "SELECT count, since FROM held_syncs WHERE scope = ?1",
            params![scope],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        tx.commit()?;
        Ok((narrow(count, "count")?, since))
    }

    /// Nothing is held back in `scope` (any more): the count starts again.
    pub fn clear_held_syncs(&self, scope: &str) -> Result<(), StoreError> {
        let tx = self.write_tx()?;
        tx.execute("DELETE FROM held_syncs WHERE scope = ?1", params![scope])?;
        tx.commit()?;
        Ok(())
    }

    /// These messages had a change a sync couldn't take (held back for a
    /// queued action, or an unreadable response, #971): each is owed a
    /// re-read of its flags once nothing is queued on it. Recorded as
    /// soon as a change is held back (#961), and again harmlessly while it is.
    pub fn owe_flags(&self, ids: &[MessageId]) -> Result<(), StoreError> {
        if ids.is_empty() {
            return Ok(());
        }
        let tx = self.write_tx()?;
        {
            let mut insert =
                tx.prepare("INSERT OR IGNORE INTO flags_owed (message_id) VALUES (?1)")?;
            for id in ids {
                insert.execute(params![id.0])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Every JMAP row of `account` is owed a re-read of its flags and
    /// mailboxes (#2524): kept just before the account's first Email state,
    /// which is "now", so `Email/changes` from it won't report what changed
    /// on the server since these rows were stored with no state. Returns how
    /// many rows weren't owed already.
    pub fn owe_jmap_account_flags(&self, account: AccountId) -> Result<usize, StoreError> {
        let tx = self.write_tx()?;
        let n = tx.execute(
            "INSERT OR IGNORE INTO flags_owed (message_id) \
             SELECT messages.id FROM messages \
             JOIN jmap_emails ON jmap_emails.message_id = messages.id \
             JOIN folders ON folders.id = messages.folder_id \
             WHERE folders.account_id = ?1",
            params![account.0],
        )?;
        tx.commit()?;
        Ok(n)
    }

    /// Whether `message` is owed a re-read of its flags, queued action or not.
    pub fn owes_flags(&self, message: MessageId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM flags_owed WHERE message_id = ?1)",
            params![message.0],
            |r| r.get(0),
        )?)
    }

    /// The owed messages of `folder` that no queued action holds any more,
    /// with their UIDs: ready to have their flags read again.
    pub fn flags_owed_ready(&self, folder: FolderId) -> Result<Vec<(MessageId, u32)>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT messages.id, messages.uid FROM flags_owed \
             JOIN messages ON messages.id = flags_owed.message_id \
             WHERE messages.folder_id = ?1 AND NOT {HAS_QUEUED_OP} ORDER BY messages.uid"
        ))?;
        let rows = stmt.query_map(params![folder.0], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, uid) = row?;
            out.push((MessageId(id), narrow(uid, "uid")?));
        }
        Ok(out)
    }

    /// [`Store::flags_owed_ready`] for a JMAP account: the first `limit`
    /// owed messages, oldest row first, with their email ids. A sync reads
    /// that many and leaves the rest to the next (#2524).
    pub fn flags_owed_ready_jmap(
        &self,
        account: AccountId,
        limit: usize,
    ) -> Result<Vec<(MessageId, String)>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT messages.id, jmap_emails.email_id FROM flags_owed \
             JOIN messages ON messages.id = flags_owed.message_id \
             JOIN jmap_emails ON jmap_emails.message_id = messages.id \
             JOIN folders ON folders.id = messages.folder_id \
             WHERE folders.account_id = ?1 AND NOT {HAS_QUEUED_OP} ORDER BY messages.id \
             LIMIT ?2"
        ))?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = stmt.query_map(params![account.0, limit], |r| {
            Ok((MessageId(r.get(0)?), r.get::<_, String>(1)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Deletes the owed rows among `ids` whose email the server no longer
    /// has (#2524), except a row an action was queued on since it was listed
    /// as ready: that one stays, still owed, and is read again once the
    /// action is done. Checked in the deleting transaction. Returns the rows
    /// deleted.
    pub fn delete_owed_gone(&self, ids: &[MessageId]) -> Result<Vec<MessageId>, StoreError> {
        let tx = self.write_tx()?;
        let mut deleted = Vec::new();
        {
            let mut delete = tx.prepare(&format!(
                "DELETE FROM messages WHERE id = ?1 AND NOT {HAS_QUEUED_OP}"
            ))?;
            for id in ids {
                if delete.execute(params![id.0])? > 0 {
                    deleted.push(*id);
                }
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    /// These messages' flags were read again: nothing is owed any more.
    pub fn flags_paid(&self, ids: &[MessageId]) -> Result<(), StoreError> {
        if ids.is_empty() {
            return Ok(());
        }
        let tx = self.write_tx()?;
        {
            let mut delete = tx.prepare("DELETE FROM flags_owed WHERE message_id = ?1")?;
            for id in ids {
                delete.execute(params![id.0])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
