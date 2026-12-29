use super::text_budget::set_text_bytes;
use super::{narrow, unread_moving_into, woken_rows, HAS_QUEUED_OP};
use crate::{
    BodyFiles, BodyState, FetchedBody, Flags, FolderId, MessageHeader, MessageId, NewMessageHeader,
    RemoteApplied, RemoteFlags, RowIdentity, Store, StoreError, ThreadId,
};
use rusqlite::{params, OptionalExtension, Row};

pub(super) const COLS: &str =
    "id, folder_id, uid, message_id_header, in_reply_to, references_json, \
    thread_id, subject, from_name, from_addr, to_json, cc_json, date, internal_date, size, \
    seen, flagged, answered, draft, deleted, keywords_json, has_attachments, snippet, body_state, \
    local_keywords_json, priority, unreadable";

/// `COLS` with an `m.` prefix, for queries that join `folders f`.
pub(super) fn prefixed_cols() -> String {
    COLS.split(", ")
        .map(|c| format!("m.{}", c.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `COLS` for a woken row (`messages m` joined to [`woken_rows`] as `w`,
/// #1840): `seen` as the destination shows it, every other column the row's.
pub(super) fn woken_cols() -> String {
    COLS.split(", ")
        .map(|c| match c.trim() {
            "seen" => "w.seen".to_owned(),
            c => format!("m.{c}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// SQL for the rows folder `folder` (a parameter such as `?1`) lists, as
/// `COLS`: its own visible rows (not hidden, not flagged `\Deleted`, #519),
/// and the woken rows waiting for their move back into it ([`woken_rows`],
/// #1840). For use as a subquery in `FROM`.
pub(super) fn listed_in(folder: &str) -> String {
    format!(
        "SELECT {COLS} FROM messages WHERE folder_id = {folder} AND hidden = 0 AND deleted = 0 \
         UNION ALL SELECT {woken} FROM messages m JOIN ({rows}) w ON w.id = m.id",
        woken = woken_cols(),
        rows = woken_rows(&format!("w.dest = {folder}"), true),
    )
}

/// The destinations of the Unified Inbox: every account's inbox-role folder.
const UNIFIED_DEST: &str = "w.dest IN (SELECT id FROM folders WHERE role = 'inbox')";

/// Wraps `inner`, a `SELECT m.*, ... FROM messages m JOIN folders f ...
/// WHERE ...` written with `{RANK}` in its column list, so only one copy of
/// each message is left. Gmail stores a message once per label (Inbox, each
/// label, All Mail), and copying a message to another folder does the same
/// on any server, so one message can be several rows.
///
/// Copies are rows of one account with the same Message-ID, date and size.
/// The Message-ID alone isn't enough: anyone can send a different message
/// that reuses it, and that one must not be hidden. A message without a
/// Message-ID is never a copy of anything.
///
/// The copy kept is one outside All Mail (archiving or moving from there does
/// nothing useful), then one whose body is downloaded, then the oldest row.
/// Rows the caller's `WHERE` leaves out (hidden, other folders) never count.
pub(super) fn one_copy_each(inner: &str, order_and_limit: &str) -> String {
    let rank = "ROW_NUMBER() OVER (PARTITION BY f.account_id, m.message_id_header, \
        CASE WHEN m.message_id_header IS NULL THEN m.id END, m.date, m.size \
        ORDER BY COALESCE(f.role, '') = 'all', m.body_state = 'fetched' DESC, m.id) AS copy_rank";
    format!(
        "SELECT {cols} FROM ({inner}) m WHERE m.copy_rank = 1 {order_and_limit}",
        cols = prefixed_cols(),
        inner = inner.replace("{RANK}", rank),
    )
}

fn flag(r: &Row<'_>, i: usize, column: &'static str) -> Result<bool, StoreError> {
    Ok(narrow::<u8>(r.get(i)?, column)? != 0)
}

pub(super) fn from_row(r: &Row<'_>) -> Result<MessageHeader, StoreError> {
    let body_state = match r.get::<_, String>(23)?.as_str() {
        "none" => BodyState::None,
        "fetched" => BodyState::Fetched,
        _ => {
            return Err(StoreError::Corrupt {
                column: "body_state",
            })
        }
    };
    let thread: Option<i64> = r.get(6)?;
    Ok(MessageHeader {
        id: MessageId(r.get(0)?),
        details: NewMessageHeader {
            folder_id: FolderId(r.get(1)?),
            uid: narrow(r.get(2)?, "uid")?,
            message_id_header: r.get(3)?,
            in_reply_to: r.get(4)?,
            references_json: r.get(5)?,
            thread_id: thread.map(ThreadId),
            subject: r.get(7)?,
            from_name: r.get(8)?,
            from_addr: r.get(9)?,
            to_json: r.get(10)?,
            cc_json: r.get(11)?,
            date: r.get(12)?,
            internal_date: r.get(13)?,
            size: r.get(14)?,
            flags: Flags {
                seen: flag(r, 15, "seen")?,
                flagged: flag(r, 16, "flagged")?,
                answered: flag(r, 17, "answered")?,
                draft: flag(r, 18, "draft")?,
                deleted: flag(r, 19, "deleted")?,
            },
            keywords_json: r.get(20)?,
            has_attachments: flag(r, 21, "has_attachments")?,
            snippet: r.get(22)?,
            attachment_names: None,
        },
        body_state,
        local_keywords_json: r.get(24)?,
        priority: crate::Priority::parse(&r.get::<_, String>(25)?),
        unreadable: flag(r, 26, "unreadable")?,
    })
}

impl Store {
    /// The same message elsewhere in its account after it moved (#748): a
    /// row with the same `Message-ID`, From address, Date and size (the first
    /// three are sender-written, so they alone could be copied by anyone who
    /// saw the message; the size is the server's, and a size of 0 means the
    /// server sent none), not hidden (deleted or moved here, still queued),
    /// and **never in Trash or Spam**: a message moved there is shown as gone,
    /// not opened from there, where Delete would remove it for good (#962
    /// self-review). Another copy in the same folder last; then Inbox, then
    /// Archive, then the rest, oldest row first.
    ///
    /// A copy whose size equals the gone row's (both known) is taken first.
    /// One where either size is unknown is taken only when it's the **only**
    /// candidate (#986): with the size check off, Message-ID, From and Date
    /// are all sender-written, so among several there's no telling which is
    /// real. `None` when the row has no `Message-ID`, is no longer stored, or
    /// nothing matches.
    pub fn moved_copy(&self, gone: MessageId) -> Result<Option<MessageId>, StoreError> {
        Ok(self.moved_copies(gone)?.into_iter().next())
    }

    /// Every copy [`Store::moved_copy`] would consider, best first: the
    /// exact-size ones, or, when there are none, the single candidate of
    /// unknown size if it's alone. The caller
    /// tries them in turn, since a stored copy can be stale too (#1030 review:
    /// the gone original itself, still stored, can be a candidate when
    /// following from its copy).
    pub fn moved_copies(&self, gone: MessageId) -> Result<Vec<MessageId>, StoreError> {
        match self.get_message_header(gone)? {
            Some(g) => self.copies_like(&g),
            None => Ok(Vec::new()),
        }
    }

    /// [`Store::moved_copies`] for a snapshot of the gone row, so the copies
    /// can still be found after a sync has deleted it (#979: a folder's sync
    /// during the follow can remove the gone row first).
    pub fn copies_like(&self, gone: &MessageHeader) -> Result<Vec<MessageId>, StoreError> {
        let g = &gone.details;
        let Some(message_id) = g
            .message_id_header
            .as_deref()
            .filter(|m| !m.trim().is_empty())
        else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(
            "SELECT m.id, m.size = ?4 AND ?4 != 0 FROM messages m \
             JOIN folders f ON f.id = m.folder_id \
             WHERE m.message_id_header = ?1 AND m.id != ?5 \
               AND f.account_id = (SELECT account_id FROM folders WHERE id = ?6) \
               AND m.deleted = 0 AND m.hidden = 0 AND m.date = ?3 \
               AND (m.size = ?4 OR m.size = 0 OR ?4 = 0) \
               AND coalesce(f.role, '') NOT IN ('trash', 'spam') \
               AND lower(coalesce(m.from_addr, '')) = lower(?2) \
             ORDER BY CASE WHEN m.size = ?4 AND ?4 != 0 THEN 0 ELSE 1 END, \
                      CASE WHEN m.folder_id = ?6 THEN 1 ELSE 0 END, \
                      CASE f.role WHEN 'inbox' THEN 0 WHEN 'archive' THEN 1 ELSE 2 END, \
                      m.id \
             LIMIT 64",
        )?;
        let candidates: Vec<(i64, bool)> = stmt
            .query_map(
                params![
                    message_id,
                    g.from_addr.as_deref().unwrap_or_default(),
                    g.date,
                    g.size,
                    gone.id.0,
                    g.folder_id.0
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?
            .collect::<Result<_, _>>()?;
        let exact: Vec<MessageId> = candidates
            .iter()
            .filter(|(_, exact)| *exact)
            .map(|(id, _)| MessageId(*id))
            .collect();
        if !exact.is_empty() {
            return Ok(exact);
        }
        // With no exact match, the one copy of unknown size, if it's the only
        // candidate: Message-ID, From and Date are all sender-written, so it's
        // never tried beside a copy the size confirms (#986; #1058 review).
        Ok(match candidates.as_slice() {
            [(id, _)] => vec![MessageId(*id)],
            _ => Vec::new(),
        })
    }

    /// Where the gone message went if it's in Trash or Spam (#979): a stored
    /// row there that [`Store::moved_copy`]'s rules would match (size 0 on
    /// either side is unknown, #1107 review) but which it never follows. Its folder and that folder's role, to say "moved to
    /// Trash" without opening it there, where Delete removes it for good.
    pub fn copy_in_bin(
        &self,
        gone: MessageId,
    ) -> Result<Option<(FolderId, crate::FolderRole)>, StoreError> {
        let found: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT m.folder_id, f.role FROM messages g \
                 JOIN folders gf ON gf.id = g.folder_id \
                 JOIN messages m ON m.message_id_header = g.message_id_header AND m.id != g.id \
                 JOIN folders f ON f.id = m.folder_id AND f.account_id = gf.account_id \
                 WHERE g.id = ?1 AND trim(coalesce(g.message_id_header, '')) != '' \
                   AND m.deleted = 0 AND m.hidden = 0 AND m.date = g.date \
                   AND (m.size = g.size OR m.size = 0 OR g.size = 0) \
                   AND f.role IN ('trash', 'spam') \
                   AND lower(coalesce(m.from_addr, '')) = lower(coalesce(g.from_addr, '')) \
                 ORDER BY CASE f.role WHEN 'trash' THEN 0 ELSE 1 END, m.id \
                 LIMIT 1",
                params![gone.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        found
            .map(|(folder, role)| Ok((FolderId(folder), crate::FolderRole::parse(&role)?)))
            .transpose()
    }

    /// Inserts the header or, if `(folder, uid)` exists, updates it. The
    /// cached-body state is kept, and so are a downloaded body's paperclip
    /// and snippet (#1726): the server's guess from the header doesn't undo
    /// what the body settled. After "forget downloaded bodies" the paperclip
    /// holds only while the body's attachment rows are there (it keeps them,
    /// #1438); a body that stored none gets the header's guess back. The
    /// snippet then follows a non-empty server snippet (JMAP's preview); an
    /// empty one (IMAP's) never blanks a stored one. The size stays the
    /// server's. A row still without a body takes the one
    /// kept for it when its message was moved into the folder (#1457). The
    /// header's attachment names go to the search index unless the body's
    /// own attachment list is there (#1441).
    pub fn upsert_message_header(&self, m: &NewMessageHeader) -> Result<MessageId, StoreError> {
        Self::upsert_header_in(&self.conn, m)
    }

    /// [`Self::upsert_message_header`] on a given connection or transaction.
    pub(crate) fn upsert_header_in(
        conn: &rusqlite::Connection,
        m: &NewMessageHeader,
    ) -> Result<MessageId, StoreError> {
        // A placeholder read at last (#3222 review): the rules see its real
        // sender for the first time, and a flag change queued on it while it
        // was a placeholder stays until it is replayed, as the flag sync
        // holds one back (#632).
        let held = format!("messages.unreadable = 1 AND {HAS_QUEUED_OP}");
        // The server's flags held back are owed a read again once nothing is
        // queued on the row, as the flag sync owes them (#971, #3227 review):
        // an Undo would otherwise leave flags the server no longer has.
        conn.execute(
            &format!(
                "INSERT OR IGNORE INTO flags_owed (message_id) SELECT messages.id FROM messages \
                 WHERE messages.folder_id = ?1 AND messages.uid = ?2 AND {held}"
            ),
            params![m.folder_id.0, m.uid],
        )?;
        let (id, no_body): (i64, bool) = conn.query_row(
            &format!("INSERT INTO messages (folder_id, uid, message_id_header, in_reply_to, \
             references_json, thread_id, subject, from_name, from_addr, to_json, cc_json, date, \
             internal_date, size, seen, flagged, answered, draft, deleted, keywords_json, \
             has_attachments, snippet) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22) \
             ON CONFLICT (folder_id, uid) DO UPDATE SET \
               message_id_header = excluded.message_id_header, in_reply_to = excluded.in_reply_to, \
               references_json = excluded.references_json, thread_id = excluded.thread_id, \
               subject = excluded.subject, from_name = excluded.from_name, \
               from_addr = excluded.from_addr, to_json = excluded.to_json, \
               cc_json = excluded.cc_json, date = excluded.date, \
               internal_date = excluded.internal_date, size = excluded.size, \
               seen = CASE WHEN {held} THEN messages.seen ELSE excluded.seen END, \
               flagged = CASE WHEN {held} THEN messages.flagged ELSE excluded.flagged END, \
               answered = CASE WHEN {held} THEN messages.answered ELSE excluded.answered END, \
               draft = CASE WHEN {held} THEN messages.draft ELSE excluded.draft END, \
               deleted = CASE WHEN {held} THEN messages.deleted ELSE excluded.deleted END, \
               keywords_json = CASE WHEN {held} THEN messages.keywords_json \
                 ELSE excluded.keywords_json END, \
               rules_done = CASE WHEN messages.unreadable = 1 THEN 0 ELSE messages.rules_done END, \
               has_attachments = CASE WHEN messages.body_state = 'fetched' \
                 OR EXISTS (SELECT 1 FROM attachments a WHERE a.message_id = messages.id) \
                 THEN messages.has_attachments ELSE excluded.has_attachments END, \
               snippet = CASE WHEN messages.body_state = 'fetched' OR excluded.snippet = '' \
                 THEN messages.snippet ELSE excluded.snippet END, \
               unreadable = 0 \
             RETURNING id, body_state = 'none'"),
            params![
                m.folder_id.0,
                m.uid,
                m.message_id_header,
                m.in_reply_to,
                m.references_json,
                m.thread_id.map(|t| t.0),
                m.subject,
                m.from_name,
                m.from_addr,
                m.to_json,
                m.cc_json,
                m.date,
                m.internal_date,
                m.size,
                m.flags.seen,
                m.flags.flagged,
                m.flags.answered,
                m.flags.draft,
                m.flags.deleted,
                m.keywords_json,
                m.has_attachments,
                m.snippet
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let id = MessageId(id);
        if let Some(names) = &m.attachment_names {
            index_header_attachment_names(conn, id, names)?;
        }
        if no_body {
            if let Some(header) = m.message_id_header.as_deref().filter(|h| !h.is_empty()) {
                adopt_moved_body(conn, id, m, header)?;
            }
        }
        Ok(id)
    }

    /// Upserts every header in one transaction: either all are saved or, on
    /// error, none are. Returns the row ids in the same order.
    pub fn upsert_message_headers(
        &self,
        headers: &[NewMessageHeader],
    ) -> Result<Vec<MessageId>, StoreError> {
        let tx = self.write_tx()?;
        let mut ids = Vec::with_capacity(headers.len());
        for h in headers {
            ids.push(Self::upsert_header_in(&tx, h)?);
        }
        tx.commit()?;
        Ok(ids)
    }

    /// Stores one batch of fetched headers in one transaction (#1326): upserts
    /// `headers`, then sets the List-Ids (M4-09) and non-normal priorities (#264) of
    /// messages of `folder` by UID. Either all of it is saved or, on error, none, so a
    /// failed write never leaves a row without the List-Id or priority it was given
    /// (that row would not be fetched again, and a List-Id rule would miss it). A batch with no
    /// List-Id and no priority costs what [`Self::upsert_message_headers`] does.
    /// Returns the row ids in the order of `headers`.
    ///
    /// The rows are stored in their own turn: any a server search stored
    /// earlier are taken off its list ([`Self::store_search_header_batch`],
    /// #3116), so they count for [`Self::paging_floor_uid`] again.
    pub fn store_header_batch(
        &self,
        folder: FolderId,
        headers: &[NewMessageHeader],
        list_ids: &[(u32, String)],
        priorities: &[(u32, crate::Priority)],
    ) -> Result<Vec<MessageId>, StoreError> {
        self.store_header_batch_as(folder, headers, list_ids, priorities, false)
    }

    /// [`Self::store_header_batch`] for the matches a server search stores
    /// (#3116): they come at any UID, so they are listed as search rows, in
    /// the same transaction, and left out of [`Self::paging_floor_uid`] until
    /// a sync or a load of older mail stores them in their own turn.
    pub fn store_search_header_batch(
        &self,
        folder: FolderId,
        headers: &[NewMessageHeader],
        list_ids: &[(u32, String)],
        priorities: &[(u32, crate::Priority)],
    ) -> Result<Vec<MessageId>, StoreError> {
        self.store_header_batch_as(folder, headers, list_ids, priorities, true)
    }

    fn store_header_batch_as(
        &self,
        folder: FolderId,
        headers: &[NewMessageHeader],
        list_ids: &[(u32, String)],
        priorities: &[(u32, crate::Priority)],
        by_search: bool,
    ) -> Result<Vec<MessageId>, StoreError> {
        let tx = self.write_tx()?;
        let mut ids = Vec::with_capacity(headers.len());
        for h in headers {
            ids.push(Self::upsert_header_in(&tx, h)?);
        }
        {
            let mut list = tx.prepare_cached(if by_search {
                "INSERT OR IGNORE INTO imap_search_rows (message_id) VALUES (?1)"
            } else {
                "DELETE FROM imap_search_rows WHERE message_id = ?1"
            })?;
            for id in &ids {
                list.execute([id.0])?;
            }
            // A row read at last pays what was owed for it (#3214).
            let mut paid =
                tx.prepare_cached("DELETE FROM headers_owed WHERE folder_id = ?1 AND uid = ?2")?;
            for h in headers {
                paid.execute(params![h.folder_id.0, h.uid])?;
            }
        }
        if !list_ids.is_empty() {
            let mut set =
                tx.prepare("UPDATE messages SET list_id = ?3 WHERE folder_id = ?1 AND uid = ?2")?;
            for (uid, list_id) in list_ids {
                set.execute(params![folder.0, uid, list_id])?;
            }
        }
        if !priorities.is_empty() {
            let mut set =
                tx.prepare("UPDATE messages SET priority = ?3 WHERE folder_id = ?1 AND uid = ?2")?;
            for (uid, priority) in priorities {
                set.execute(params![folder.0, uid, priority.as_str()])?;
            }
        }
        tx.commit()?;
        Ok(ids)
    }

    /// The UIDs stored for the folder, ascending.
    pub fn list_uids(&self, folder: FolderId) -> Result<Vec<u32>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT uid FROM messages WHERE folder_id = ?1 ORDER BY uid")?;
        let mut rows = stmt.query(params![folder.0])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(narrow(r.get(0)?, "uid")?);
        }
        Ok(out)
    }

    /// The lowest UID stored for the folder, if it has any messages.
    pub fn oldest_uid(&self, folder: FolderId) -> Result<Option<u32>, StoreError> {
        let uid: Option<i64> = self.conn.query_row(
            "SELECT min(uid) FROM messages WHERE folder_id = ?1",
            params![folder.0],
            |r| r.get(0),
        )?;
        uid.map(|u| narrow(u, "uid")).transpose()
    }

    /// Takes `rows` off the server search's list without writing their headers
    /// again (#3116 review): loading older mail reached them in its own turn, and
    /// a fetch would write over flags a queued change holds back. Returns how
    /// many were listed; unlisted rows are left as they are.
    pub fn unmark_imap_search_rows(&self, rows: &[MessageId]) -> Result<usize, StoreError> {
        let tx = self.write_tx()?;
        let mut taken = 0usize;
        {
            let mut stmt =
                tx.prepare_cached("DELETE FROM imap_search_rows WHERE message_id = ?1")?;
            for row in rows {
                taken = taken.saturating_add(stmt.execute([row.0])?);
            }
        }
        tx.commit()?;
        Ok(taken)
    }

    /// The lowest UID loaded in the folder's own turn, by a sync or a load of
    /// older mail: [`Self::oldest_uid`] without the rows only a server search
    /// stored (#3116). Loading older mail pages below it, so an old search
    /// match doesn't make it skip the mail between.
    pub fn paging_floor_uid(&self, folder: FolderId) -> Result<Option<u32>, StoreError> {
        let uid: Option<i64> = self.conn.query_row(
            "SELECT min(m.uid) FROM messages m WHERE m.folder_id = ?1 \
             AND NOT EXISTS (SELECT 1 FROM imap_search_rows s WHERE s.message_id = m.id)",
            params![folder.0],
            |r| r.get(0),
        )?;
        uid.map(|u| narrow(u, "uid")).transpose()
    }

    /// The highest UID stored for the folder, if it has any messages.
    pub fn newest_uid(&self, folder: FolderId) -> Result<Option<u32>, StoreError> {
        let uid: Option<i64> = self.conn.query_row(
            "SELECT max(uid) FROM messages WHERE folder_id = ?1",
            params![folder.0],
            |r| r.get(0),
        )?;
        uid.map(|u| narrow(u, "uid")).transpose()
    }

    /// Applies what the server reported for messages already stored, in
    /// one transaction: deletes the `expunged` UIDs (with their bodies and
    /// attachment metadata) and sets the flags in `flags`. UIDs that are not
    /// stored are ignored, and so are the flags of messages with a queued
    /// action (the server hasn't seen it yet, so its flags are stale).
    /// Returns how many messages were deleted or had
    /// their flags actually changed, and how many flag changes were held
    /// back for a queued action (#632). On error nothing is changed.
    pub fn apply_remote_changes(
        &self,
        folder: FolderId,
        expunged: &[u32],
        flags: &[RemoteFlags],
    ) -> Result<RemoteApplied, StoreError> {
        let tx = self.write_tx()?;
        let mut changed = 0usize;
        let mut held_back = 0usize;
        let mut held_ids = Vec::new();
        {
            let mut delete =
                tx.prepare("DELETE FROM messages WHERE folder_id = ?1 AND uid = ?2")?;
            for uid in expunged {
                changed = changed.saturating_add(delete.execute(params![folder.0, uid])?);
            }
            let mut update = tx.prepare(&format!(
                "UPDATE messages SET seen = ?3, flagged = ?4, answered = ?5, draft = ?6,                  deleted = ?7, keywords_json = ?8                  WHERE folder_id = ?1 AND uid = ?2 AND (seen IS NOT ?3 OR flagged IS NOT ?4                  OR answered IS NOT ?5 OR draft IS NOT ?6 OR deleted IS NOT ?7                  OR keywords_json IS NOT ?8) \
                 AND NOT {HAS_QUEUED_OP}"
            ))?;
            // A reported change to a row with a queued op is held back (#632),
            // even when the server's flags equal the row's: an Undo puts the row
            // back as it was before the op, away from the server's, and only a
            // change asked for again brings the server's flags (#659 oracle).
            let mut held = tx.prepare(&format!(
                "SELECT id FROM messages WHERE folder_id = ?1 AND uid = ?2 \
                 AND {HAS_QUEUED_OP}"
            ))?;
            // A folder with nothing queued holds nothing back: skip the count (#659 review).
            let folder_has_ops: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM pending_ops WHERE folder_id = ?1)",
                params![folder.0],
                |r| r.get(0),
            )?;
            for f in flags {
                if folder_has_ops {
                    let ids = held.query_map(params![folder.0, f.uid], |r| r.get(0))?;
                    for id in ids {
                        held_ids.push(MessageId(id?));
                        held_back = held_back.saturating_add(1);
                    }
                }
                changed = changed.saturating_add(update.execute(params![
                    folder.0,
                    f.uid,
                    f.flags.seen,
                    f.flags.flagged,
                    f.flags.answered,
                    f.flags.draft,
                    f.flags.deleted,
                    f.keywords_json
                ])?);
            }
        }
        tx.commit()?;
        Ok(RemoteApplied {
            changed,
            held_back,
            held_ids,
        })
    }

    /// Returns the header, or `None` if it doesn't exist.
    pub fn get_message_header(&self, id: MessageId) -> Result<Option<MessageHeader>, StoreError> {
        let sql = format!("SELECT {COLS} FROM messages WHERE id = ?1");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![id.0])?;
        rows.next()?.map(from_row).transpose()
    }

    /// Sets the system flags. Returns whether the message exists.
    pub fn set_flags(&self, id: MessageId, f: Flags) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE messages SET seen=?2, flagged=?3, answered=?4, draft=?5, deleted=?6 \
             WHERE id=?1",
            params![id.0, f.seen, f.flagged, f.answered, f.draft, f.deleted],
        )?;
        Ok(n > 0)
    }

    /// The Unified Inbox (M4-01): messages of every account's inbox-role
    /// folder, by `date DESC, id DESC` (ties across accounts break on the
    /// row id, so pages with the same `limit` and consecutive `offset`s have
    /// no duplicates or gaps). Hidden messages and ones flagged `\Deleted`
    /// (#519) are left out, except a woken message waiting for its move back
    /// to an inbox ([`woken_rows`], #1840). Each comes with its account.
    pub fn list_unified_inbox(
        &self,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<(MessageHeader, crate::AccountId)>, StoreError> {
        let cols = COLS
            .split(',')
            .map(|c| format!("m.{}", c.trim()))
            .collect::<Vec<_>>()
            .join(", ");
        // The woken rows waiting to come back to an inbox are listed too
        // (#1840), under the same order, so pages stay without duplicates or
        // gaps.
        let sql = format!(
            "SELECT {cols}, f.account_id FROM messages m JOIN folders f ON f.id = m.folder_id \
             WHERE f.role = 'inbox' AND m.hidden = 0 AND m.deleted = 0 \
             UNION ALL SELECT {woken}, f.account_id FROM messages m \
             JOIN folders f ON f.id = m.folder_id JOIN ({rows}) w ON w.id = m.id \
             ORDER BY {date} DESC, 1 DESC LIMIT ?1 OFFSET ?2",
            // A compound's ORDER BY names result columns by position: `id`
            // is the first, `date` found by name so a new column can't shift it.
            date = COLS
                .split(", ")
                .position(|c| c.trim() == "date")
                .map_or(1, |i| i.saturating_add(1)),
            woken = woken_cols(),
            rows = woken_rows(UNIFIED_DEST, true),
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![limit, offset])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let header = from_row(r)?;
            // The column after COLS, counted so a new header column can't shift it.
            out.push((header, crate::AccountId(r.get(COLS.split(',').count())?)));
        }
        Ok(out)
    }

    /// Which of `ids` are still listed (#580): in `folder`, or with `None`
    /// in any account's inbox (the Unified Inbox), and not hidden by a
    /// queued move or flagged `\Deleted` (#519), or a woken message listed
    /// there until its move back ([`woken_rows`], #1840). For "After deleting or
    /// moving": whether a neighbour is still there is asked of it directly,
    /// however much mail arrived since. Returns them in the order given.
    pub fn still_listed(
        &self,
        ids: &[MessageId],
        folder: Option<FolderId>,
    ) -> Result<Vec<MessageId>, StoreError> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT 1 FROM messages m JOIN folders f ON f.id = m.folder_id \
             WHERE m.id = ?1 AND m.hidden = 0 AND m.deleted = 0 \
               AND (f.id = ?2 OR (?2 IS NULL AND f.role = 'inbox')) \
             UNION ALL SELECT 1 FROM ({rows}) x WHERE x.id = ?1",
            rows = woken_rows(
                &format!("w.dest = ?2 OR (?2 IS NULL AND {UNIFIED_DEST})"),
                true
            ),
        ))?;
        let mut out = Vec::new();
        for id in ids {
            if stmt.exists(params![id.0, folder.map(|f| f.0)])? {
                out.push(*id);
            }
        }
        Ok(out)
    }

    /// The draft to edit when message `id` is tapped (#1043), or `None` to
    /// read it: the message itself when its folder has the Drafts role, else
    /// the account's Drafts copy of a message flagged `\Draft` (RFC 9051
    /// §2.3.2) outside Trash and Spam. A copy has the same Message-ID, date
    /// and size, as in `one_copy_each`: Gmail keeps one per label (Starred, a
    /// label, All mail), and search or a conversation may show any of them.
    /// The match is not a Gmail quirk: on any server, a `\Draft` message
    /// copied out of Drafts is the same draft, and editing it means editing
    /// the Drafts copy. With several Drafts copies, the newest row wins.
    ///
    /// Only a Drafts copy is ever edited: the upload replaces it and sending
    /// or discarding expunges it (#1245 review). A `\Draft` message with no
    /// copy in Drafts, say one another client left in the Inbox, opens to
    /// read, so the Inbox copy is never expunged. So does a deleted draft in
    /// Trash or Spam. `None` for an unknown id, and when the tapped row or the
    /// Drafts copy is hidden by a queued move or delete or flagged `\Deleted`,
    /// which the lists leave out (#519).
    pub fn draft_to_edit(&self, id: MessageId) -> Result<Option<MessageId>, StoreError> {
        // The copy is looked up by Message-ID, so it uses that column's index.
        let mut stmt = self.conn.prepare_cached(
            "SELECT CASE WHEN f.role = 'drafts' THEN m.id ELSE ( \
                 SELECT d.id FROM messages d JOIN folders df ON df.id = d.folder_id \
                 WHERE d.message_id_header = m.message_id_header \
                   AND d.date = m.date AND d.size = m.size \
                   AND df.account_id = f.account_id AND df.role = 'drafts' \
                   AND d.hidden = 0 AND d.deleted = 0 \
                 ORDER BY d.id DESC LIMIT 1) END \
             FROM messages m JOIN folders f ON f.id = m.folder_id \
             WHERE m.id = ?1 AND m.hidden = 0 AND m.deleted = 0 \
               AND (f.role = 'drafts' OR (m.draft = 1 \
                 AND f.role IS NOT 'trash' AND f.role IS NOT 'spam' \
                 AND m.message_id_header IS NOT NULL))",
        )?;
        let draft: Option<Option<i64>> = stmt.query_row(params![id.0], |r| r.get(0)).optional()?;
        Ok(draft.flatten().map(MessageId))
    }

    /// Unread messages across every account's inbox (not hidden or flagged
    /// `\Deleted`, #519), plus the unread messages a queued move is taking
    /// into an inbox (#1448) and the woken ones listed there until their move
    /// back (#1840), as [`Store::count_unread`] counts them.
    pub fn count_unified_unread(&self) -> Result<u64, StoreError> {
        let n: i64 = self.conn.query_row(
            &format!(
                "SELECT (SELECT count(*) FROM messages m JOIN folders f ON f.id = m.folder_id \
                 WHERE f.role = 'inbox' AND m.hidden = 0 AND m.deleted = 0 AND m.seen = 0) + ({}) \
                 + (SELECT count(*) FROM ({}) x WHERE x.seen = 0)",
                unread_moving_into(
                    "o.dest_folder_id IN (SELECT id FROM folders WHERE role = 'inbox')"
                ),
                woken_rows(UNIFIED_DEST, false)
            ),
            [],
            |r| r.get(0),
        )?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Lists a folder's messages by `date DESC, id DESC`, leaving out ones
    /// hidden by a queued move or delete, and ones flagged `\Deleted` on
    /// the server, as other clients do (#519): a move on a server without
    /// MOVE or UIDPLUS leaves its original so. A woken message waiting for its
    /// move back to this folder is listed by its row in Snoozed ([`listed_in`],
    /// #1840). Pages made with the same `limit` and consecutive `offset`s have
    /// no duplicates or gaps.
    pub fn list_messages(
        &self,
        folder: FolderId,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<MessageHeader>, StoreError> {
        let sql = format!(
            "SELECT {COLS} FROM ({listed}) ORDER BY date DESC, id DESC LIMIT ?2 OFFSET ?3",
            listed = listed_in("?1"),
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![folder.0, limit, offset])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(from_row(r)?);
        }
        Ok(out)
    }

    /// Forgets downloaded bodies (#1054, a debug tool for QA): every message
    /// of `folder`, or of every folder when `None`, goes back to "not
    /// downloaded" and its stored raw message is dropped, so the next open
    /// fetches it from the server again (and can find it gone or moved).
    /// Messages of local-only accounts are left alone: there is no server to
    /// fetch them from. The body's words leave the search index; the snippet and
    /// attachment list stay, and so do the attachment names in the index
    /// (#1438): they describe the message, not the text that was dropped.
    /// Every such message's text counts as not searched again (#2052),
    /// including text indexed from a text part alone, whose words leave the
    /// index too. Returns how many bodies were forgotten.
    pub fn forget_downloaded_bodies(&self, folder: Option<FolderId>) -> Result<usize, StoreError> {
        let tx = self.write_tx()?;
        let chosen = "SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id              JOIN accounts a ON a.id = f.account_id              WHERE m.body_state = 'fetched' AND a.local_only = 0              AND (?1 IS NULL OR m.folder_id = ?1)";
        let folder = folder.map(|f| f.0);
        tx.execute(
            &format!("DELETE FROM message_bodies WHERE message_id IN ({chosen})"),
            params![folder],
        )?;
        // The search index forgets the body's words too (#1056 review): a search
        // must not still find a message by text it no longer holds.
        tx.execute(
            &format!("UPDATE messages_fts SET body_text = '' WHERE rowid IN ({chosen})"),
            params![folder],
        )?;
        let n = tx.execute(
            &format!(
                "UPDATE messages SET body_state = 'none', text_state = 0, text_bytes = 0, \
                 text_dropped = 0 WHERE id IN ({chosen})"
            ),
            params![folder],
        )?;
        // Text indexed from a text part alone, or found missing (#2052), is
        // forgotten too, so its text is searched again from scratch.
        let parts = "SELECT m.id FROM messages m JOIN folders f ON f.id = m.folder_id \
             JOIN accounts a ON a.id = f.account_id \
             WHERE m.body_state = 'none' AND m.text_state <> 0 AND a.local_only = 0 \
             AND (?1 IS NULL OR m.folder_id = ?1)";
        tx.execute(
            &format!("UPDATE messages_fts SET body_text = '' WHERE rowid IN ({parts})"),
            params![folder],
        )?;
        tx.execute(
            &format!(
                "UPDATE messages SET text_state = 0, text_bytes = 0, text_dropped = 0 \
                 WHERE id IN ({parts})"
            ),
            params![folder],
        )?;
        // Bodies kept for moved messages go too (#1457), or a later sync would
        // bring a forgotten body back.
        tx.execute(
            "DELETE FROM moved_bodies WHERE ?1 IS NULL OR dest_folder_id = ?1",
            params![folder],
        )?;
        tx.commit()?;
        Ok(n)
    }

    /// Stores the raw message and marks the body as fetched, atomically.
    /// Returns whether the message exists; if not, nothing is stored.
    pub fn store_body(
        &self,
        id: MessageId,
        raw: &[u8],
        fetched_at: i64,
    ) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let n = tx.execute(
            "UPDATE messages SET body_state = 'fetched', text_state = 1 WHERE id = ?1",
            params![id.0],
        )?;
        if n == 0 {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO message_bodies (message_id, raw, fetched_at) VALUES (?1,?2,?3) \
             ON CONFLICT (message_id) DO UPDATE SET raw = excluded.raw, \
             fetched_at = excluded.fetched_at",
            params![id.0, raw, fetched_at],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Like [`Store::store_body`], and in the same transaction sets the
    /// snippet and `has_attachments` (whether the reader lists a file,
    /// [`BodyFiles::listed`], #1405) and replaces the message's attachment
    /// metadata. `attachments` is `None` for a body that couldn't be
    /// parsed: its attachment list is unknown, so `has_attachments`, the
    /// list and the searchable names stay as they were. Returns whether the
    /// message exists; if not, nothing is stored. On error nothing is stored.
    pub fn store_parsed_body(
        &self,
        id: MessageId,
        raw: &[u8],
        fetched_at: i64,
        snippet: &str,
        attachments: Option<BodyFiles<'_>>,
    ) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let n = tx.execute(
            "UPDATE messages SET body_state = 'fetched', text_state = 1, snippet = ?2, \
             has_attachments = coalesce(?3, has_attachments) WHERE id = ?1",
            params![id.0, snippet, attachments.map(|a| a.listed)],
        )?;
        if n == 0 {
            return Ok(false);
        }
        write_body_parts(&tx, id, raw, fetched_at, attachments)?;
        tx.commit()?;
        Ok(true)
    }

    /// [`Store::store_parsed_body`], plus the search text, but only while row
    /// `id` still holds the message `identity` names (#488, #503). Row ids
    /// are reused once a row is deleted (`INTEGER PRIMARY KEY`), so without
    /// this a body fetched for one message could be saved into another that
    /// took its id meanwhile. `false` (nothing written) if the row is gone or
    /// holds another message now.
    pub fn store_parsed_body_for(
        &self,
        id: MessageId,
        identity: RowIdentity<'_>,
        body: &FetchedBody<'_>,
    ) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let has_attachments = body.attachments.map(|a| a.listed);
        let n = match identity {
            RowIdentity::Imap {
                folder,
                uidvalidity,
                uid,
            } => tx.execute(
                "UPDATE messages SET body_state = 'fetched', text_state = 1, snippet = ?2, \
                 has_attachments = coalesce(?3, has_attachments) WHERE id = ?1 AND folder_id = ?4 AND uid = ?5 AND EXISTS (SELECT 1 FROM folders f \
                 WHERE f.id = ?4 AND f.uidvalidity = ?6)",
                params![
                    id.0,
                    body.snippet,
                    has_attachments,
                    folder.0,
                    uid,
                    uidvalidity
                ],
            )?,
            RowIdentity::Jmap { account, email_id } => tx.execute(
                "UPDATE messages SET body_state = 'fetched', text_state = 1, snippet = ?2, \
                 has_attachments = coalesce(?3, has_attachments) WHERE id = ?1 \
                 AND EXISTS (SELECT 1 FROM jmap_emails j \
                 JOIN folders f ON f.id = messages.folder_id \
                 WHERE j.message_id = ?1 AND j.email_id = ?4 AND f.account_id = ?5)",
                params![id.0, body.snippet, has_attachments, email_id, account.0],
            )?,
        };
        if n == 0 {
            return Ok(false);
        }
        write_body_parts(&tx, id, body.raw, body.fetched_at, body.attachments)?;
        tx.execute(
            "UPDATE messages_fts SET body_text = ?2 WHERE rowid = ?1",
            params![id.0, body.body_text],
        )?;
        set_text_bytes(&tx, id, body.body_text.len())?;
        tx.commit()?;
        Ok(true)
    }

    /// Messages whose body should be downloaded ahead of time (M4-25): of
    /// the folder's `newest` messages that arrived at or after `since`
    /// (unix seconds, `internal_date`), the ones without a stored body and
    /// at most `max_size` bytes, newest first. Hidden rows (a queued move or
    /// delete) are left out. Returns each row id with its UID.
    pub fn prefetch_candidates(
        &self,
        folder: FolderId,
        since: i64,
        newest: u32,
        max_size: i64,
    ) -> Result<Vec<(MessageId, u32)>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, uid FROM (                SELECT id, uid, size, body_state, internal_date FROM messages                WHERE folder_id = ?1 AND hidden = 0 AND deleted = 0 AND internal_date >= ?2                ORDER BY internal_date DESC, id DESC LIMIT ?3              ) WHERE body_state = 'none' AND size <= ?4              ORDER BY internal_date DESC, id DESC",
        )?;
        let mut rows = stmt.query(params![folder.0, since, newest, max_size])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push((MessageId(r.get(0)?), narrow(r.get(1)?, "uid")?));
        }
        Ok(out)
    }

    /// Returns the cached raw message, if any.
    pub fn get_body(&self, id: MessageId) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT raw FROM message_bodies WHERE message_id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Up to `limit` messages whose snippet still needs repairing (#1246):
    /// rows synced before #1244 whose snippet is an HTML document's tags,
    /// queued by migration 0051. Oldest queued first.
    pub fn snippet_repair_batch(&self, limit: u32) -> Result<Vec<MessageId>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT message_id FROM snippet_repairs ORDER BY message_id LIMIT ?1")?;
        let rows = stmt.query_map(params![limit], |r| r.get(0).map(MessageId))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Ends the snippet repair of `id` (#1246): writes `snippet` and the
    /// search text `body_text`, each only when given, and takes `id` off the
    /// queue, in one transaction. A message deleted meanwhile changes
    /// nothing (its queue row went with it), and the search text is left
    /// alone once the body it came from was forgotten.
    pub fn finish_snippet_repair(
        &self,
        id: MessageId,
        snippet: Option<&str>,
        body_text: Option<&str>,
    ) -> Result<(), StoreError> {
        let tx = self.write_tx()?;
        if let Some(snippet) = snippet {
            tx.execute(
                "UPDATE messages SET snippet = ?2 WHERE id = ?1",
                params![id.0, snippet],
            )?;
        }
        if let Some(text) = body_text {
            tx.execute(
                "UPDATE messages_fts SET body_text = ?2 WHERE rowid = ?1                  AND EXISTS (SELECT 1 FROM message_bodies WHERE message_id = ?1)",
                params![id.0, text],
            )?;
            // Only a body that is still stored gets its text back.
            tx.execute(
                "UPDATE messages SET text_bytes = ?2, text_dropped = 0 WHERE id = ?1 \
                 AND EXISTS (SELECT 1 FROM message_bodies WHERE message_id = ?1)",
                params![id.0, i64::try_from(text.len()).unwrap_or(i64::MAX)],
            )?;
        }
        tx.execute(
            "DELETE FROM snippet_repairs WHERE message_id = ?1",
            params![id.0],
        )?;
        tx.commit()?;
        Ok(())
    }
}

/// Gives row `id`, just stored without a body, the body stashed when its
/// message was moved into its folder (#1457), on `conn` or the caller's
/// transaction: raw message, snippet, attachment list and search text, all
/// copied in SQL, and the stash row goes. Only on an exact match of folder,
/// Message-ID, size and internal date: a sender picks the Message-ID, never
/// the server's internal date, so another message can't take the body. The
/// copy runs in a savepoint, so it is all done or not at all. It is best
/// effort (#1457 review): a stash row that can't be copied is dropped, and the
/// row stays without a body to download as usual, so one bad row never stops
/// the folder's headers being stored.
fn adopt_moved_body(
    conn: &rusqlite::Connection,
    id: MessageId,
    m: &NewMessageHeader,
    header: &str,
) -> Result<(), StoreError> {
    let stash: Option<i64> = conn
        .query_row(
            "SELECT id FROM moved_bodies WHERE dest_folder_id = ?1 AND message_id_header = ?2 \
             AND size = ?3 AND internal_date = ?4 ORDER BY stashed_at DESC, id DESC LIMIT 1",
            params![m.folder_id.0, header, m.size, m.internal_date],
            |r| r.get(0),
        )
        .optional()?;
    let Some(stash) = stash else {
        return Ok(());
    };
    conn.execute_batch("SAVEPOINT adopt_moved_body")?;
    match copy_moved_body(conn, id, stash) {
        Ok(()) => {}
        // A full disk or a busy database is no fault of the row: the caller retries.
        Err(e) if e.is_disk_full() || e.is_busy() => {
            conn.execute_batch("ROLLBACK TO adopt_moved_body; RELEASE adopt_moved_body")?;
            return Err(e);
        }
        Err(_) => {
            conn.execute_batch("ROLLBACK TO adopt_moved_body")?;
            conn.execute("DELETE FROM moved_bodies WHERE id = ?1", params![stash])?;
        }
    }
    conn.execute_batch("RELEASE adopt_moved_body")?;
    Ok(())
}

/// The copy of [`adopt_moved_body`]: stash row `stash` into row `id`.
fn copy_moved_body(
    conn: &rusqlite::Connection,
    id: MessageId,
    stash: i64,
) -> Result<(), StoreError> {
    conn.execute(
        "UPDATE messages SET body_state = 'fetched', text_state = 1, \
         snippet = (SELECT snippet FROM moved_bodies WHERE id = ?2), \
         has_attachments = (SELECT has_attachments FROM moved_bodies WHERE id = ?2) \
         WHERE id = ?1",
        params![id.0, stash],
    )?;
    conn.execute(
        "INSERT INTO message_bodies (message_id, raw, fetched_at) \
         SELECT ?1, raw, fetched_at FROM moved_bodies WHERE id = ?2 \
         ON CONFLICT (message_id) DO UPDATE SET raw = excluded.raw, \
         fetched_at = excluded.fetched_at",
        params![id.0, stash],
    )?;
    conn.execute(
        "DELETE FROM attachments WHERE message_id = ?1",
        params![id.0],
    )?;
    conn.execute(
        "INSERT INTO attachments (message_id, part_id, filename, mime_type, size, content_id, \
         is_inline) \
         SELECT ?1, json_extract(j.value, '$.part_id'), json_extract(j.value, '$.filename'), \
         json_extract(j.value, '$.mime_type'), json_extract(j.value, '$.size'), \
         json_extract(j.value, '$.content_id'), json_extract(j.value, '$.is_inline') \
         FROM moved_bodies s, json_each(s.attachments_json) j WHERE s.id = ?2 \
         ORDER BY j.key",
        params![id.0, stash],
    )?;
    conn.execute(
        "UPDATE messages_fts SET body_text = (SELECT body_text FROM moved_bodies WHERE id = ?2) \
         WHERE rowid = ?1",
        params![id.0, stash],
    )?;
    conn.execute(
        "UPDATE messages SET text_dropped = 0, text_bytes = coalesce((SELECT \
         length(CAST(body_text AS BLOB)) FROM moved_bodies WHERE id = ?2), 0) WHERE id = ?1",
        params![id.0, stash],
    )?;
    index_attachment_names(conn, id)?;
    conn.execute("DELETE FROM moved_bodies WHERE id = ?1", params![stash])?;
    Ok(())
}

/// Most characters of attachment names in one message's search row
/// (#1438), so one message with many or long names can't bloat the index.
pub(crate) const MAX_ATTACHMENT_NAME_CHARS: usize = 65_536;

/// The search text of message `?1`'s attachment names (#1438), from its
/// attachment list: the non-inline ones with a name that isn't blank,
/// joined with a space in list order, cut to [`MAX_ATTACHMENT_NAME_CHARS`]
/// characters. Migration 0054 fills existing rows the same way. The order
/// is `group_concat`'s own `ORDER BY` (SQLite 3.44): an aggregate needn't
/// keep a subquery's order.
const ATTACHMENT_NAMES: &str = "coalesce(substr((SELECT group_concat(filename, ' ' ORDER BY id) \
     FROM attachments WHERE message_id = ?1 AND is_inline = 0 \
     AND filename IS NOT NULL AND trim(filename) <> ''), 1, 65536), '')";

/// Indexes row `id`'s attachment names from its attachment list (#1438),
/// replacing any it had.
pub(super) fn index_attachment_names(
    conn: &rusqlite::Connection,
    id: MessageId,
) -> Result<(), StoreError> {
    conn.execute(
        &format!("UPDATE messages_fts SET attachment_names = {ATTACHMENT_NAMES} WHERE rowid = ?1"),
        params![id.0],
    )?;
    Ok(())
}

/// Indexes the attachment names the server reported with row `id`'s
/// header (#1441), replacing the ones an earlier header sync wrote. Not
/// while the row has a downloaded body or an attachment list: the full
/// parse's names are the better ones. A full parse that found no
/// attachments leaves no list, so once such a body is forgotten a later
/// header sync of the row writes the server's names again (a known UID
/// isn't fetched again, so this is rare). The names are joined and cut as
/// [`ATTACHMENT_NAMES`] does.
pub(super) fn index_header_attachment_names(
    conn: &rusqlite::Connection,
    id: MessageId,
    names: &[String],
) -> Result<(), StoreError> {
    let text: String = names
        .iter()
        .map(String::as_str)
        .filter(|n| !n.trim_matches(' ').is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_ATTACHMENT_NAME_CHARS)
        .collect();
    conn.execute(
        "UPDATE messages_fts SET attachment_names = ?2 WHERE rowid = ?1 \
         AND attachment_names IS NOT ?2 \
         AND NOT EXISTS (SELECT 1 FROM messages WHERE id = ?1 AND body_state = 'fetched') \
         AND NOT EXISTS (SELECT 1 FROM attachments WHERE message_id = ?1)",
        params![id.0, text],
    )?;
    Ok(())
}

/// The raw message and its attachment list, inside `tx`, for a row whose
/// state was just set. With no list (`None`: the body couldn't be parsed)
/// the stored list and the searchable names are left as they are.
fn write_body_parts(
    tx: &rusqlite::Transaction<'_>,
    id: MessageId,
    raw: &[u8],
    fetched_at: i64,
    attachments: Option<BodyFiles<'_>>,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO message_bodies (message_id, raw, fetched_at) VALUES (?1,?2,?3) \
         ON CONFLICT (message_id) DO UPDATE SET raw = excluded.raw, \
         fetched_at = excluded.fetched_at",
        params![id.0, raw, fetched_at],
    )?;
    let Some(BodyFiles {
        parts: attachments, ..
    }) = attachments
    else {
        return Ok(());
    };
    tx.execute(
        "DELETE FROM attachments WHERE message_id = ?1",
        params![id.0],
    )?;
    for a in attachments {
        tx.execute(
            "INSERT INTO attachments (message_id, part_id, filename, mime_type, size, \
             content_id, is_inline) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                id.0,
                a.part_id,
                a.filename,
                a.mime_type,
                a.size,
                a.content_id,
                a.is_inline
            ],
        )?;
    }
    index_attachment_names(tx, id)
}
