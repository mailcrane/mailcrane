//! Conversation threads (M4-02). See `migrations/0011_threading.sql`. The
//! linking rules live in `mailcrane-core`'s `threading`; these are the
//! building blocks it runs inside [`Store::in_transaction`].

use super::messages::{from_row, listed_in, one_copy_each};
use super::{narrow, woken_rows};
use crate::{
    AccountId, ArrivalKey, FolderId, MessageHeader, MessageId, Store, StoreError, ThreadId,
    ThreadMessages, ThreadRead,
};
use rusqlite::params;

/// Most (name, address) pairs a conversation row carries. Far more than the
/// 4 labels shown, because the store can't tell which pairs make the same
/// label (one name at many addresses, `support+1@…`, `support+2@…`, or a
/// look-alike name that gives way to its address): the apps pick the labels
/// (#1466).
pub const MAX_PARTICIPANT_PAIRS: usize = 64;

/// Most pairs one address contributes to a conversation row (#1466 review):
/// enough for a few people behind one notification or list address, and
/// fewer than the 4 labels shown, so one address can't take them all.
pub const PAIRS_PER_ADDRESS: usize = 3;

/// A message still to be put in a thread, with what threading needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnthreadedMessage {
    pub id: MessageId,
    pub account_id: AccountId,
    /// Its folder, so whoever threads it can say which folders changed (#745).
    pub folder_id: FolderId,
    pub message_id_header: Option<String>,
    pub in_reply_to: Option<String>,
    pub references_json: String,
    pub subject: String,
    pub date: i64,
}

/// One row of the conversation list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadSummary {
    pub thread_id: ThreadId,
    /// The subject of the newest message in the folder.
    pub subject: String,
    /// Senders in the folder as (display name, address), newest first, one
    /// per distinct pair (at most [`PAIRS_PER_ADDRESS`] per address and
    /// [`MAX_PARTICIPANT_PAIRS`] in all). The apps pick
    /// the label to show and keep 4 (`mailcrane-ffi`'s `threads.rs`), so a
    /// look-alike name can give way to the address (#1466).
    pub participants: Vec<(Option<String>, Option<String>)>,
    /// Messages of the thread in this folder.
    pub message_count: u32,
    pub unread_count: u32,
    /// Newest date in this folder, unix seconds.
    pub last_date: i64,
    pub has_attachments: bool,
    pub is_flagged: bool,
    /// The newest message in the folder (opened when the thread has one).
    pub newest_message_id: MessageId,
    /// Each listed message's `keywords_json` and `local_keywords_json`, for
    /// the conversation's colour flags (#262): the union of its messages'.
    pub keywords_json: Vec<String>,
}

/// When a message arrived, the order [`Store::thread_messages`] picks a
/// conversation's newest by (#2905 review): the server's arrival time (IMAP
/// `INTERNALDATE`), which no sender writes, or the `Date:` header when none is
/// known. The sender writes `Date:`, so ranked by it a flood dated 2099 would
/// push every real reply out of the read, and a reply dated 1970 would never
/// get in. `Date:` only orders what is shown. [`MessageHeader::arrival`] is
/// the same key in Rust.
const ARRIVAL: &str = "CASE WHEN internal_date > 0 THEN internal_date ELSE date END";

impl Store {
    /// Runs `f` in one transaction: committed if it returns `Ok`, rolled
    /// back otherwise. The threading functions below don't open their own
    /// transactions, so they can run inside it; other store functions must
    /// not be called from `f`.
    pub fn in_transaction<T>(
        &self,
        f: impl FnOnce(&Store) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        crate::retry_busy(|| self.conn.execute_batch("BEGIN IMMEDIATE"))?;
        match f(self) {
            Ok(value) => match self.conn.execute_batch("COMMIT") {
                Ok(()) => Ok(value),
                Err(e) => {
                    // SQLite can keep the transaction open after a failed
                    // COMMIT (a deferred foreign-key violation, a full disk,
                    // an I/O error), holding the write lock (#2330). Roll it
                    // back, unless SQLite already did, and return the
                    // COMMIT's error, not the ROLLBACK's.
                    if !self.conn.is_autocommit() {
                        let _ = self.conn.execute_batch("ROLLBACK");
                    }
                    Err(e.into())
                }
            },
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// Messages without a thread (`None`: of every account), oldest row
    /// first.
    pub fn unthreaded_messages(
        &self,
        account: Option<AccountId>,
    ) -> Result<Vec<UnthreadedMessage>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT m.id, f.account_id, m.message_id_header, m.in_reply_to, m.references_json, \
             m.subject, m.date, m.folder_id FROM messages m JOIN folders f ON f.id = m.folder_id \
             WHERE m.thread_id IS NULL AND (?1 IS NULL OR f.account_id = ?1) ORDER BY m.id",
        )?;
        let rows = stmt.query_map(params![account.map(|a| a.0)], |r| {
            Ok(UnthreadedMessage {
                id: MessageId(r.get(0)?),
                account_id: AccountId(r.get(1)?),
                message_id_header: r.get(2)?,
                in_reply_to: r.get(3)?,
                references_json: r.get(4)?,
                subject: r.get(5)?,
                date: r.get(6)?,
                folder_id: FolderId(r.get(7)?),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The threads any of `keys` already belongs to.
    pub fn threads_for_keys(
        &self,
        account: AccountId,
        keys: &[String],
    ) -> Result<Vec<ThreadId>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT thread_id FROM thread_keys WHERE account_id = ?1 AND key = ?2",
        )?;
        let mut out = Vec::new();
        for key in keys {
            let mut rows = stmt.query(params![account.0, key])?;
            while let Some(row) = rows.next()? {
                let id = ThreadId(row.get(0)?);
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        Ok(out)
    }

    /// Threads of messages with the subject key `subject` and the given
    /// `kind` dated within `[from, to]`.
    pub fn threads_for_subject(
        &self,
        account: AccountId,
        subject: &str,
        kind: u8,
        from: i64,
        to: i64,
    ) -> Result<Vec<ThreadId>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT DISTINCT m.thread_id FROM messages m JOIN folders f ON f.id = m.folder_id \
             WHERE m.thread_subject = ?2 AND m.subject_kind = ?3 AND m.date BETWEEN ?4 AND ?5 \
             AND f.account_id = ?1 AND m.thread_id IS NOT NULL",
        )?;
        let rows = stmt.query_map(params![account.0, subject, kind, from, to], |r| {
            Ok(ThreadId(r.get(0)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// A new, empty thread.
    pub fn create_thread(
        &self,
        account: AccountId,
        subject: &str,
        date: i64,
    ) -> Result<ThreadId, StoreError> {
        self.conn.execute(
            "INSERT INTO threads (account_id, subject, last_date) VALUES (?1, ?2, ?3)",
            params![account.0, subject, date],
        )?;
        Ok(ThreadId(self.conn.last_insert_rowid()))
    }

    /// Moves everything of `losers` into `winner` and deletes them.
    pub fn merge_threads(&self, winner: ThreadId, losers: &[ThreadId]) -> Result<(), StoreError> {
        for loser in losers.iter().filter(|l| **l != winner) {
            self.conn.execute(
                "UPDATE messages SET thread_id = ?1 WHERE thread_id = ?2",
                params![winner.0, loser.0],
            )?;
            self.conn.execute(
                "UPDATE thread_keys SET thread_id = ?1 WHERE thread_id = ?2",
                params![winner.0, loser.0],
            )?;
            self.conn.execute(
                "UPDATE threads SET last_date = max(last_date, \
                 (SELECT last_date FROM threads WHERE id = ?2)) WHERE id = ?1",
                params![winner.0, loser.0],
            )?;
            self.conn
                .execute("DELETE FROM threads WHERE id = ?1", params![loser.0])?;
        }
        Ok(())
    }

    /// Records that `keys` belong to `thread`.
    pub fn bind_thread_keys(
        &self,
        account: AccountId,
        keys: &[String],
        thread: ThreadId,
    ) -> Result<(), StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "INSERT INTO thread_keys (account_id, key, thread_id) VALUES (?1, ?2, ?3) \
             ON CONFLICT (account_id, key) DO UPDATE SET thread_id = excluded.thread_id",
        )?;
        for key in keys {
            stmt.execute(params![account.0, key, thread.0])?;
        }
        Ok(())
    }

    /// Puts a message in `thread`, with its subject key and kind.
    pub fn set_message_thread(
        &self,
        message: MessageId,
        thread: ThreadId,
        subject_key: &str,
        kind: u8,
        date: i64,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE messages SET thread_id = ?2, thread_subject = ?3, subject_kind = ?4 WHERE id = ?1",
            params![message.0, thread.0, subject_key, kind],
        )?;
        self.conn.execute(
            "UPDATE threads SET last_date = max(last_date, ?2) WHERE id = ?1",
            params![thread.0, date],
        )?;
        Ok(())
    }

    /// The conversation of each of `messages` that is in one (#2336): a
    /// `(message, thread)` pair per id, in the order given, each id once. A
    /// message not threaded yet, or an id with no row, gives no pair. A read:
    /// it threads nothing. Meant for the one or two open messages, so it
    /// reads them one by one.
    pub fn thread_ids_of(
        &self,
        messages: &[MessageId],
    ) -> Result<Vec<(MessageId, ThreadId)>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT thread_id FROM messages WHERE id = ?1 AND thread_id IS NOT NULL",
        )?;
        let mut out: Vec<(MessageId, ThreadId)> = Vec::new();
        for id in messages {
            if out.iter().any(|(seen, _)| seen == id) {
                continue;
            }
            let mut rows = stmt.query(params![id.0])?;
            if let Some(row) = rows.next()? {
                out.push((*id, ThreadId(row.get(0)?)));
            }
        }
        Ok(out)
    }

    /// Forgets every thread of `account`, for a full rebuild.
    pub fn clear_threads(&self, account: AccountId) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE messages SET thread_id = NULL, thread_subject = NULL, subject_kind = 0 \
             WHERE folder_id IN (SELECT id FROM folders WHERE account_id = ?1)",
            params![account.0],
        )?;
        self.conn.execute(
            "DELETE FROM thread_keys WHERE account_id = ?1",
            params![account.0],
        )?;
        self.conn.execute(
            "DELETE FROM threads WHERE account_id = ?1",
            params![account.0],
        )?;
        Ok(())
    }

    /// The conversations with messages in `folder`, newest first. Hidden
    /// messages (queued moves or deletes) and ones flagged `\Deleted` (#519)
    /// are left out; woken ones the folder lists until their move back are
    /// in (#1840).
    pub fn list_threads(
        &self,
        folder: FolderId,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<ThreadSummary>, StoreError> {
        // The rows the folder lists, woken ones waiting for their move back
        // included (#1840), as the flat list has them.
        let listed = listed_in("?1");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT thread_id, count(*), sum(seen = 0), max(date), max(has_attachments), \
             max(flagged) FROM ({listed}) \
             WHERE thread_id IS NOT NULL GROUP BY thread_id \
             ORDER BY max(date) DESC, thread_id DESC LIMIT ?2 OFFSET ?3",
        ))?;
        let rows = stmt
            .query_map(params![folder.0, limit, offset], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut people = self.conn.prepare_cached(&format!(
            "SELECT id, subject, from_name, from_addr, keywords_json, local_keywords_json \
             FROM ({listed}) WHERE thread_id = ?2 ORDER BY date DESC, id DESC",
        ))?;
        let mut out = Vec::with_capacity(rows.len());
        for (thread, count, unread, last, attach, flagged) in rows {
            let mut participants: Vec<(Option<String>, Option<String>)> = Vec::new();
            let mut seen: std::collections::HashSet<(String, String)> =
                std::collections::HashSet::new();
            let mut per_address: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            let mut subject = String::new();
            let mut newest = None;
            let mut keywords_json = Vec::new();
            let mut q = people.query(params![folder.0, thread])?;
            while let Some(r) = q.next()? {
                keywords_json.push(r.get::<_, String>(4)?);
                keywords_json.push(r.get::<_, String>(5)?);
                if newest.is_none() {
                    newest = Some(MessageId(r.get(0)?));
                    subject = r.get(1)?;
                }
                let name: Option<String> = r.get(2)?;
                let addr: Option<String> = r.get(3)?;
                if participants.len() >= MAX_PARTICIPANT_PAIRS {
                    continue;
                }
                // One pair per distinct (address, name): people who share an
                // address (`"Ana" <notifications@…>`, `"Bob" <…>`) each
                // stay, and at most PAIRS_PER_ADDRESS per address, so one
                // sender writing under many names can't crowd the others out.
                let key_name = name.as_deref().map_or("", str::trim).to_lowercase();
                let key_addr = addr.as_deref().map_or("", str::trim).to_ascii_lowercase();
                if key_name.is_empty() && key_addr.is_empty() {
                    continue;
                }
                let at_address = per_address.get(&key_addr).copied().unwrap_or(0);
                if (!key_addr.is_empty() && at_address >= PAIRS_PER_ADDRESS)
                    || !seen.insert((key_addr.clone(), key_name))
                {
                    continue;
                }
                per_address.insert(key_addr, at_address.saturating_add(1));
                participants.push((name, addr));
            }
            let Some(newest) = newest else { continue };
            out.push(ThreadSummary {
                thread_id: ThreadId(thread),
                subject,
                participants,
                message_count: narrow(count, "count")?,
                unread_count: narrow(unread, "unread")?,
                last_date: last,
                has_attachments: attach != 0,
                is_flagged: flagged != 0,
                newest_message_id: newest,
                keywords_json,
            });
        }
        Ok(out)
    }

    /// The visible messages of `thread` in `folder` only, newest first: what
    /// a conversation row in that folder's list stands for (M4-14), woken
    /// ones the folder lists until their move back included (#1840).
    pub fn thread_message_ids_in_folder(
        &self,
        folder: FolderId,
        thread: ThreadId,
    ) -> Result<Vec<MessageId>, StoreError> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT id FROM ({listed}) WHERE thread_id = ?2 ORDER BY date DESC, id DESC",
            listed = listed_in("?1"),
        ))?;
        let ids = stmt
            .query_map(params![folder.0, thread.0], |r| r.get::<_, i64>(0))?
            .map(|r| r.map(MessageId))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    /// Every message of a thread across its account's folders, oldest
    /// first, leaving out hidden ones, ones flagged `\Deleted` (#519) and
    /// those in Trash or Spam. A woken message waiting for its move back is
    /// included by its hidden row in Snoozed, as its destination lists it
    /// (#1840). A message stored in several folders comes once (see
    /// `one_copy_each` in `repo/messages.rs`).
    ///
    /// Opened from a conversation row of a Trash or Spam folder (`origin`,
    /// #2150), it is that folder's messages of the thread instead, as the row
    /// counted them (`listed_in`): its visible rows and the woken ones waiting
    /// to move back into it. Any other origin, or one that isn't a folder of
    /// the thread's account (removed by a sync, say), reads as with none, so a
    /// stale id never empties an open conversation (#785).
    ///
    /// At most `read.newest` of those messages, the newest by arrival
    /// ([`ARRIVAL`], then id), so a conversation of thousands never reads in
    /// whole (#2905); with them, the newest `read.older` of the older unread
    /// ones (#2905 review), so an unread message is never left out while fewer
    /// than that many are, and every older one in `read.keep`, so one the
    /// caller shows never leaves when it is read (the caller bounds how many
    /// it passes). Kept by message: a kept row's copy, shown in its place
    /// once its body is downloaded, is kept too. Unread as listed: a woken
    /// message to be marked unread counts as unread. Still oldest first by
    /// date. Copies are folded into one before the bounds count, so they count
    /// messages, not rows.
    ///
    /// More than `read.older` older unread ones: the oldest of them are left
    /// out of this read like older read ones, and reached by paging
    /// ([`Store::thread_messages_before`], #2923, #2931).
    pub fn thread_messages(
        &self,
        thread: ThreadId,
        origin: Option<FolderId>,
        read: ThreadRead<'_>,
    ) -> Result<Vec<MessageHeader>, StoreError> {
        Ok(self.read_thread(thread, origin, read)?.messages)
    }

    /// [`Store::thread_messages`], with how many messages it left out and
    /// where the next page of older ones starts (#2935, #2931), from the same
    /// query, so the count and the messages always agree.
    pub fn read_thread(
        &self,
        thread: ThreadId,
        origin: Option<FolderId>,
        read: ThreadRead<'_>,
    ) -> Result<ThreadMessages, StoreError> {
        // `u` numbers the unread ones (a woken row by the `seen` its listing
        // shows, not its hidden row's) newest first, among those past the
        // newest. `total` counts the whole conversation, before the bounds.
        let origin = self.origin_of(thread, origin)?;
        let sql = format!(
            "{ranked} SELECT * FROM (\
               SELECT r.*, ROW_NUMBER() OVER (\
                 PARTITION BY r.unread AND r.n > ?4 ORDER BY r.n) AS u, \
                 COUNT(*) OVER () AS total \
               FROM r) \
             WHERE n <= ?4 OR kept OR (unread AND u <= ?5) \
             ORDER BY date, id",
            ranked = ranked_thread(origin.is_some()),
        );
        let (messages, ranks, total) = self.query_ranked(
            &sql,
            thread,
            origin,
            read.keep,
            &[i64::from(read.newest), i64::from(read.older)],
        )?;
        let left_out = total.saturating_sub(i64::try_from(messages.len()).unwrap_or(i64::MAX));
        // Where the read stops being whole: the last of the messages it has
        // from the newest down without a gap. Each one left out is older.
        let next = if left_out > 0 {
            let mut ranks: Vec<(i64, usize)> =
                ranks.into_iter().enumerate().map(|(i, n)| (n, i)).collect();
            ranks.sort_unstable();
            let mut last = None;
            for (expected, (n, i)) in (1..).zip(ranks) {
                if n != expected {
                    break;
                }
                last = Some(i);
            }
            Some(match last.and_then(|i| messages.get(i)) {
                Some(m) => ArrivalKey::of(m),
                // Not even the newest is in it: page from the top.
                None => ArrivalKey {
                    arrival: i64::MAX,
                    id: MessageId(i64::MAX),
                },
            })
        } else {
            None
        };
        Ok(ThreadMessages {
            messages,
            left_out: saturate(left_out),
            next,
        })
    }

    /// The next page of a conversation's older messages (#2931): the newest
    /// `limit` of those strictly older than `before` in its arrival order
    /// (newest first by [`ARRIVAL`], then id), leaving out the ones in `keep`
    /// (those the caller already shows), oldest first by date, as
    /// [`Store::thread_messages`] reads them: the same folder rules, the same
    /// `origin`, copies folded first. A keyset page, not an offset: mail that
    /// arrives meanwhile is newer than `before` and never shifts it, and a
    /// `before` whose message has gone still marks the same place.
    /// `left_out` counts the older ones still to page, `next` is where they
    /// start.
    pub fn thread_messages_before(
        &self,
        thread: ThreadId,
        origin: Option<FolderId>,
        before: ArrivalKey,
        limit: u32,
        keep: &[MessageId],
    ) -> Result<ThreadMessages, StoreError> {
        // `p` numbers the older ones not kept, newest first; `total` counts
        // them.
        let origin = self.origin_of(thread, origin)?;
        let sql = format!(
            "{ranked} SELECT * FROM (\
               SELECT r.*, ROW_NUMBER() OVER (PARTITION BY r.kept ORDER BY r.n) AS p, \
                 COUNT(*) OVER (PARTITION BY r.kept) AS total \
               FROM r WHERE r.arr < ?5 OR (r.arr = ?5 AND r.id < ?6)) \
             WHERE NOT kept AND p <= ?4 \
             ORDER BY date, id",
            ranked = ranked_thread(origin.is_some()),
        );
        let (messages, _, total) = self.query_ranked(
            &sql,
            thread,
            origin,
            keep,
            &[i64::from(limit), before.arrival, before.id.0],
        )?;
        let left_out = total.saturating_sub(i64::try_from(messages.len()).unwrap_or(i64::MAX));
        let next = if left_out > 0 {
            Some(
                messages
                    .iter()
                    .map(ArrivalKey::of)
                    .min_by_key(|k| (k.arrival, k.id.0))
                    .unwrap_or(before),
            )
        } else {
            None
        };
        Ok(ThreadMessages {
            messages,
            left_out: saturate(left_out),
            next,
        })
    }

    /// Runs a statement built on [`ranked_thread`] with `origin` resolved:
    /// its messages, each one's `n`, and its `total` (0 with no row).
    fn query_ranked(
        &self,
        sql: &str,
        thread: ThreadId,
        origin: Option<FolderId>,
        keep: &[MessageId],
        rest: &[i64],
    ) -> Result<(Vec<MessageHeader>, Vec<i64>, i64), StoreError> {
        // A JSON array of ids, for `json_each`.
        let keep = format!(
            "[{}]",
            keep.iter()
                .map(|id| id.0.to_string())
                .collect::<Vec<_>>()
                .join(",")
        );
        let mut stmt = self.conn.prepare(sql)?;
        let mut bound: Vec<&dyn rusqlite::ToSql> = vec![&thread.0];
        let origin_id = origin.map(|f| f.0);
        bound.push(&origin_id);
        bound.push(&keep);
        bound.extend(rest.iter().map(|v| v as &dyn rusqlite::ToSql));
        let mut rows = stmt.query(bound.as_slice())?;
        let (mut messages, mut ranks, mut total) = (Vec::new(), Vec::new(), 0);
        while let Some(r) = rows.next()? {
            messages.push(from_row(r)?);
            ranks.push(r.get::<_, i64>("n")?);
            total = r.get::<_, i64>("total")?;
        }
        Ok((messages, ranks, total))
    }

    /// `origin` as a read uses it: the thread account's Trash or Spam folder,
    /// else none (#2150, #785).
    fn origin_of(
        &self,
        thread: ThreadId,
        origin: Option<FolderId>,
    ) -> Result<Option<FolderId>, StoreError> {
        match origin {
            Some(folder) => self.trash_or_spam_of_thread(folder, thread),
            None => Ok(None),
        }
    }

    /// `folder`, when it is a Trash or Spam folder of `thread`'s account
    /// (#2150); otherwise none.
    fn trash_or_spam_of_thread(
        &self,
        folder: FolderId,
        thread: ThreadId,
    ) -> Result<Option<FolderId>, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT f.id FROM folders f JOIN threads t ON t.account_id = f.account_id \
             WHERE f.id = ?1 AND t.id = ?2 AND f.role IN ('trash', 'spam')",
        )?;
        let mut rows = stmt.query(params![folder.0, thread.0])?;
        Ok(match rows.next()? {
            Some(r) => Some(FolderId(r.get(0)?)),
            None => None,
        })
    }
}

/// SQL: `keep_set` and `r`, a conversation's messages as
/// [`Store::thread_messages`] counts them, each with `n` (its place newest
/// first by arrival, `id` breaking a tie so two reads agree), `arr` (its
/// arrival), `unread` and `kept`. The statement binds `?1` the thread,
/// `?2` the origin (resolved by [`Store::origin_of`]; NULL when none,
/// and then unused) and `?3` the kept ids as a JSON array; the caller's
/// own start at `?4`.
fn ranked_thread(origin: bool) -> String {
    let woken = if origin {
        woken_rows("w.dest = ?2", true)
    } else {
        // `spam` is the role a Spam folder is stored with
        // (`FolderRole::Spam`); `junk` was never written (#2150).
        woken_rows(
            "w.dest IN (SELECT t.id FROM folders t \
             WHERE COALESCE(t.role, '') NOT IN ('trash', 'spam'))",
            true,
        )
    };
    let sql = if origin {
        // The origin folder's rows only, so its copies are ranked among
        // themselves: a copy in the Inbox never takes the place of the
        // one in Trash.
        one_copy_each(
            &format!(
                "SELECT m.*, {{RANK}} FROM messages m JOIN folders f ON f.id = m.folder_id \
                 WHERE m.thread_id = ?1 AND m.deleted = 0 \
                 AND ((m.folder_id = ?2 AND m.hidden = 0) \
                   OR m.id IN (SELECT id FROM ({woken})))",
            ),
            "",
        )
    } else {
        one_copy_each(
            &format!(
                "SELECT m.*, {{RANK}} FROM messages m JOIN folders f ON f.id = m.folder_id \
                 WHERE m.thread_id = ?1 AND m.deleted = 0 \
                 AND (m.hidden = 0 OR m.id IN (SELECT id FROM ({woken}))) \
                 AND COALESCE(f.role, '') NOT IN ('trash', 'spam')",
            ),
            "",
        )
    };
    // `kept` marks a message in `keep`, by any of its copies (same
    // Message-ID, date and size, as `one_copy_each` folds them). The extra
    // columns come last, after the ones `from_row` reads. `keep_set`
    // resolves `keep` once, not per row (#2905 review): the `IN`s over it
    // aren't correlated, so each is built once and looked up by index. No
    // NULL header on either side of the copies' `IN`, which would make
    // SQLite scan the whole set to tell NULL from false. A kept id whose
    // row was deleted (the message moved, #2940) is found in `gone_copies`,
    // so its copy in the new folder is still kept.
    format!(
        "WITH keep_set AS (\
           SELECT k.id, k.message_id_header, k.date, k.size \
           FROM json_each(?3) j JOIN messages k ON k.id = j.value \
           UNION ALL \
           SELECT g.id, g.message_id_header, g.date, g.size \
           FROM json_each(?3) j JOIN gone_copies g ON g.id = j.value), \
         r AS (\
           SELECT c.*, \
             ROW_NUMBER() OVER (ORDER BY {ARRIVAL} DESC, c.id DESC) AS n, \
             {ARRIVAL} AS arr, \
             (c.seen = 0 OR c.id IN (SELECT id FROM ({woken}) WHERE seen = 0)) AS unread, \
             IFNULL(c.id IN (SELECT id FROM keep_set) \
               OR (c.message_id_header IS NOT NULL \
                 AND (c.message_id_header, c.date, c.size) IN \
                   (SELECT message_id_header, date, size FROM keep_set \
                    WHERE message_id_header IS NOT NULL)), 0) AS kept \
           FROM ({sql}) c)"
    )
}

/// `n` as a count the apps take: never negative, at most `u32::MAX`.
fn saturate(n: i64) -> u32 {
    u32::try_from(n.max(0)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use crate::{Store, StoreError};

    type R = Result<(), Box<dyn std::error::Error>>;

    /// A failed COMMIT leaves no transaction open (#2330): SQLite keeps it
    /// open after a deferred foreign-key violation, so `in_transaction` must
    /// roll it back and still return the COMMIT's own error.
    #[test]
    fn a_failed_commit_is_rolled_back_and_later_writes_work() -> R {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("m.db");
        let store = Store::open(&path)?;
        store
            .conn
            .execute_batch("CREATE TABLE probe_2330 (v TEXT NOT NULL)")?;

        let failed = store.in_transaction(|s| {
            s.conn.execute_batch("PRAGMA defer_foreign_keys = ON")?;
            // No message 999999: the deferred check fails at COMMIT.
            s.conn.execute(
                "INSERT INTO attachments (message_id, part_id, mime_type, size) \
                 VALUES (999999, '1', 'text/plain', 1)",
                [],
            )?;
            Ok(())
        });
        match failed {
            Err(StoreError::Sqlite(rusqlite::Error::SqliteFailure(e, _))) => {
                assert_eq!(e.code, rusqlite::ErrorCode::ConstraintViolation);
            }
            other => return Err(format!("expected the COMMIT's error, got {other:?}").into()),
        }
        assert!(store.conn.is_autocommit(), "the transaction is closed");
        let orphans: i64 = store.conn.query_row(
            "SELECT COUNT(*) FROM attachments WHERE message_id = 999999",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(orphans, 0, "the failed write is rolled back");

        // A write_tx-based call works.
        store.delete_message_rows(&[])?;
        // The next in_transaction works.
        store.in_transaction(|_| Ok(()))?;
        // A plain write is committed, not left in an open transaction.
        store
            .conn
            .execute("INSERT INTO probe_2330 (v) VALUES ('kept')", [])?;

        // Another connection can take the write lock while this one is open.
        let other = Store::open(&path)?;
        other.set_busy_timeout(std::time::Duration::from_millis(100))?;
        other.delete_message_rows(&[])?;
        drop(other);

        drop(store);
        let reopened = Store::open(&path)?;
        let kept: Vec<String> = reopened
            .conn
            .prepare("SELECT v FROM probe_2330")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        assert_eq!(kept, vec!["kept".to_owned()]);
        Ok(())
    }
}
