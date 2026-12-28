//! New-mail notifications (M4-05): which inbox messages to notify, each
//! until the app acknowledges it (#1350). See
//! `migrations/0013_notifications.sql` and `0044_notice_ack.sql`.

use crate::{AccountId, FolderId, MessageId, Store, StoreError};
use rusqlite::params;

/// A message to notify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMail {
    pub message_id: MessageId,
    pub account_id: AccountId,
    pub subject: String,
    pub from_name: Option<String>,
    pub from_addr: Option<String>,
    /// When it arrived on the server, unix seconds UTC.
    pub internal_date: i64,
    /// The key the account remembers it by (its Message-ID, else its folder
    /// and UID). [`Store::ack_new_mail`] acknowledges by this, not by the
    /// row, which may be gone or replaced by then (#1350).
    pub key: String,
}

impl NewMail {
    /// What [`Store::ack_new_mail`] takes for this message.
    #[must_use]
    pub fn ack_key(&self) -> (AccountId, &str) {
        (self.account_id, self.key.as_str())
    }
}

/// How long `notified` keeps a key: 90 days.
const KEEP_SECS: i64 = 90 * 24 * 60 * 60;

/// How many times a take returns a message the app hasn't acknowledged;
/// after that it counts as acknowledged (#1350).
pub const MAX_DELIVERIES: i64 = 3;

/// The key a message is remembered by: its Message-ID, else its folder and UID.
const KEY: &str = "COALESCE(m.message_id_header, 'uid:' || m.folder_id || ':' || m.uid)";

impl Store {
    /// The inbox messages to notify now, oldest first, at most `limit`.
    /// Each is returned again by later calls until [`Store::ack_new_mail`]
    /// acknowledges it (#1350), while it still qualifies, at most
    /// [`MAX_DELIVERIES`] times in all.
    ///
    /// A message qualifies if it is in `inbox`, unread, not deleted, not a
    /// draft, not from `own_address`, not hidden by a snooze, not a
    /// placeholder for one whose headers couldn't be read (#3219 review: it
    /// has no sender or subject to show, and a date borrowed from its
    /// neighbour), arrived at or after `since` (unix seconds), and was not
    /// acknowledged before. A
    /// returned message that stops qualifying (read, deleted, moved,
    /// snoozed) counts as acknowledged, so it isn't returned later either.
    ///
    /// The first call for an account only records the qualifying messages
    /// already there, as acknowledged, and returns nothing, so adding an
    /// account doesn't notify its whole inbox. It does nothing until `inbox`
    /// has been synced once (it has a UIDVALIDITY), so that first look sees
    /// the real inbox rather than an empty one.
    ///
    /// One transaction: on failure nothing is recorded.
    pub fn take_new_mail(
        &self,
        account: AccountId,
        inbox: FolderId,
        own_address: &str,
        since: i64,
        now: i64,
        limit: u32,
    ) -> Result<Vec<NewMail>, StoreError> {
        let tx = self.write_tx()?;
        let synced: Option<Option<i64>> = tx
            .query_row(
                "SELECT uidvalidity FROM folders WHERE id = ?1 AND account_id = ?2",
                params![inbox.0, account.0],
                |r| r.get(0),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                e => Err(e),
            })?;
        if !matches!(synced, Some(Some(_))) {
            return Ok(Vec::new());
        }
        let primed: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM notify_accounts WHERE account_id = ?1)",
            params![account.0],
            |r| r.get(0),
        )?;
        // With a block list, a message waits until the rules have looked at
        // it (#3017): a blocked sender's mail never notifies before it goes
        // to the Trash. Nor is one hidden by a queued move or delete (the
        // block list's move to the Trash, held for replay while offline):
        // undone, it shows again and is returned then. Only for returning
        // it: the "no longer qualifying" update below must not ack one that
        // is merely waiting.
        const RULES_RAN: &str = "AND m.hidden = 0 AND (m.rules_done = 1 OR NOT EXISTS \
             (SELECT 1 FROM blocked_senders b WHERE b.account_id = ?4))";
        let condition = format!(
            "m.folder_id = ?1 AND m.seen = 0 AND m.deleted = 0 AND m.draft = 0 \
             AND m.unreadable = 0 AND m.internal_date >= ?2 \
             AND lower(COALESCE(m.from_addr, '')) <> lower(?3) \
             AND NOT EXISTS (SELECT 1 FROM snoozes s WHERE s.local_message_id = m.id) \
             AND NOT EXISTS (SELECT 1 FROM notified n \
                             WHERE n.account_id = ?4 AND n.key = {KEY} AND n.acked = 1)"
        );
        if primed {
            // Delivered often enough: stop returning it (#1350).
            tx.execute(
                "UPDATE notified SET acked = 1 \
                 WHERE account_id = ?1 AND acked = 0 AND deliveries >= ?2",
                params![account.0, MAX_DELIVERIES],
            )?;
            // Returned before but no longer qualifying (read, deleted, moved,
            // snoozed, too old): it is never returned again. Only a key that
            // still has a row in the account counts: one with no row at all
            // (expunged, or its folder being downloaded again after a
            // UIDVALIDITY change) stays pending and is returned only if a
            // qualifying row comes back.
            tx.execute(
                &format!(
                    "UPDATE notified SET acked = 1 WHERE account_id = ?4 AND acked = 0 \
                     AND key NOT IN (SELECT {KEY} FROM messages m WHERE {condition}) \
                     AND key IN (SELECT {KEY} FROM messages m \
                                 JOIN folders f ON f.id = m.folder_id WHERE f.account_id = ?4)"
                ),
                params![inbox.0, since, own_address, account.0],
            )?;
        }
        let found = if primed {
            let mut stmt = tx.prepare(&format!(
                "SELECT m.id, m.subject, m.from_name, m.from_addr, m.internal_date, {KEY} \
                 FROM messages m WHERE {condition} {RULES_RAN} \
                 ORDER BY m.internal_date ASC, m.id ASC LIMIT ?5"
            ))?;
            let rows = stmt.query_map(
                params![inbox.0, since, own_address, account.0, i64::from(limit)],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                },
            )?;
            let mut found = Vec::new();
            for row in rows {
                let (id, subject, from_name, from_addr, internal_date, key) = row?;
                found.push((
                    NewMail {
                        message_id: MessageId(id),
                        account_id: account,
                        subject,
                        from_name,
                        from_addr,
                        internal_date,
                        key: key.clone(),
                    },
                    key,
                ));
            }
            found
        } else {
            Vec::new()
        };
        if primed {
            // Recorded as delivered, not acknowledged: returned again until the
            // app acknowledges it. Two copies with one key count once.
            let mut counted = std::collections::HashSet::new();
            for (_, key) in &found {
                if !counted.insert(key.as_str()) {
                    continue;
                }
                tx.execute(
                    "INSERT INTO notified (account_id, key, notified_at, acked, deliveries) \
                     VALUES (?1, ?2, ?3, 0, 1) \
                     ON CONFLICT (account_id, key) DO UPDATE SET deliveries = deliveries + 1",
                    params![account.0, key, now],
                )?;
            }
        } else {
            // First look: remember everything that would qualify, notify nothing.
            tx.execute(
                &format!(
                    "INSERT OR IGNORE INTO notified (account_id, key, notified_at) \
                     SELECT ?4, {KEY}, ?5 FROM messages m WHERE {condition}"
                ),
                params![inbox.0, since, own_address, account.0, now],
            )?;
            tx.execute(
                "INSERT INTO notify_accounts (account_id, primed_at) VALUES (?1, ?2)",
                params![account.0, now],
            )?;
        }
        tx.execute(
            "DELETE FROM notified WHERE notified_at < ?1",
            params![now.saturating_sub(KEEP_SECS)],
        )?;
        tx.commit()?;
        Ok(found.into_iter().map(|(mail, _)| mail).collect())
    }

    /// Acknowledges new mail the app has notified, or decided not to
    /// (#1350), by its account and key ([`NewMail::ack_key`]): no take
    /// returns it again, even if its row was deleted or replaced after the
    /// take (a move, a folder downloaded again). Unknown keys are ignored.
    /// Returns how many keys were acknowledged.
    pub fn ack_new_mail<'a>(
        &self,
        keys: impl IntoIterator<Item = (AccountId, &'a str)>,
    ) -> Result<usize, StoreError> {
        let tx = self.write_tx()?;
        let mut acked = 0;
        for (account, key) in keys {
            acked += tx.execute(
                "UPDATE notified SET acked = 1 \
                 WHERE account_id = ?1 AND key = ?2 AND acked = 0",
                params![account.0, key],
            )?;
        }
        tx.commit()?;
        Ok(acked)
    }

    /// Every stored copy of the message `key` names in `account` (#1454,
    /// #1548), with its folder and whether it still looks like new mail:
    /// unread, not flagged `\Deleted`, not hidden by a queued move or delete
    /// (#519), not a draft, and not snoozed (the same snooze test as
    /// [`Store::take_new_mail`]). `key` is a [`NewMail::key`]: a Message-ID,
    /// else `uid:<folder>:<uid>`, matched as the take builds it, so a copy
    /// downloaded again under a new row (a UIDVALIDITY change) is found by
    /// its Message-ID. Empty when no copy is stored. Which folder counts as
    /// the inbox is the caller's rule. Read-only.
    pub fn copies_of_key(
        &self,
        account: AccountId,
        key: &str,
    ) -> Result<Vec<(FolderId, bool)>, StoreError> {
        // The UID form, for a message without a Message-ID; any other key
        // only matches a Message-ID.
        let (folder, uid) = key
            .strip_prefix("uid:")
            .and_then(|rest| rest.split_once(':'))
            .and_then(|(f, u)| Some((f.parse::<i64>().ok()?, u.parse::<i64>().ok()?)))
            .map_or((None, None), |(f, u)| (Some(f), Some(u)));
        let mut stmt = self.conn.prepare_cached(
            "SELECT m.folder_id, \
             (m.seen = 0 AND m.deleted = 0 AND m.hidden = 0 AND m.draft = 0 \
              AND NOT EXISTS (SELECT 1 FROM snoozes s WHERE s.local_message_id = m.id)) \
             FROM messages m JOIN folders f ON f.id = m.folder_id \
             WHERE f.account_id = ?1 AND (m.message_id_header = ?2 \
               OR (m.message_id_header IS NULL AND m.folder_id = ?3 AND m.uid = ?4)) \
             ORDER BY m.id",
        )?;
        let rows = stmt.query_map(params![account.0, key, folder, uid], |r| {
            Ok((FolderId(r.get(0)?), r.get::<_, bool>(1)?))
        })?;
        Ok(rows.collect::<Result<Vec<_>, rusqlite::Error>>()?)
    }
}
