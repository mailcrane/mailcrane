//! Running a search (M4-03). The core builds the FTS5 expression (every
//! user term quoted) and the filters; this runs them with bound parameters.

use super::messages::{from_row, one_copy_each, COLS};
use super::narrow;
use super::text_budget::set_text_bytes;
use crate::{
    AccountId, ColourLabel, FolderId, FolderRole, MessageHeader, MessageId, RowIdentity, Store,
    StoreError, TextState,
};
use rusqlite::{params, types::Value};

/// What to search for. Every field narrows the results; an empty filter
/// matches everything in scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchFilter {
    /// The account to search; `None` searches every account (M4-21).
    pub account: Option<AccountId>,
    /// Only accounts whose address or name contains this
    /// (case-insensitive), for `account:`.
    pub account_name: Option<String>,
    /// Only this folder, if set.
    pub folder: Option<FolderId>,
    /// Only folders whose name contains this (case-insensitive), for `in:`.
    pub folder_name: Option<String>,
    /// With `folder_name`: folders with this role match too (#1404), so
    /// `in:spam` finds the folder the drawer calls Spam whatever the server
    /// names it. Ignored without `folder_name`.
    pub folder_role: Option<FolderRole>,
    /// An FTS5 `MATCH` expression built from quoted terms only.
    pub fts: Option<String>,
    pub unread: bool,
    pub flagged: bool,
    pub has_attachment: bool,
    /// Colour flags each result must have, on the server or kept on this
    /// device (#262).
    pub labels: Vec<ColourLabel>,
    /// Header date at or after this (Unix seconds).
    pub after: Option<i64>,
    /// Header date before this (Unix seconds).
    pub before: Option<i64>,
    pub limit: u32,
}

impl Store {
    /// The messages matching `filter`, newest first, leaving out hidden ones
    /// and ones flagged `\Deleted` (#519).
    /// A message stored in several of the searched folders comes once (see
    /// `one_copy_each` in `repo/messages.rs`), and `limit` counts messages,
    /// not copies.
    pub fn search_messages(&self, filter: &SearchFilter) -> Result<Vec<MessageHeader>, StoreError> {
        self.search_messages_from(filter, 0)
    }

    /// Like [`Self::search_messages`], leaving out the first `offset`
    /// matches (#2135): a page of `filter.limit` matches of the same newest
    /// first order. Date then id orders every match, so consecutive pages
    /// neither repeat nor skip one while the matches stay the same. An
    /// offset past the last match gives an empty page.
    pub fn search_messages_from(
        &self,
        filter: &SearchFilter,
        offset: u32,
    ) -> Result<Vec<MessageHeader>, StoreError> {
        let mut args: Vec<Value> = Vec::new();
        let mut sql = format!(
            "SELECT m.*, {{RANK}} FROM messages m JOIN folders f ON f.id = m.folder_id \
             WHERE m.hidden = 0 AND m.deleted = 0{}",
            on_rows(&conditions(filter, &mut args), "m", "f"),
        );
        if let Some(fts) = &filter.fts {
            args.push(Value::Text(fts.clone()));
            sql.push_str(&format!(
                " AND m.id IN (SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?{})",
                args.len()
            ));
        }
        args.push(Value::Integer(i64::from(filter.limit)));
        args.push(Value::Integer(i64::from(offset)));
        let tail = format!(
            "ORDER BY m.date DESC, m.id DESC LIMIT ?{} OFFSET ?{}",
            args.len() - 1,
            args.len()
        );
        let sql = one_copy_each(&sql, &tail);
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(args))?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(from_row(r)?);
        }
        Ok(out)
    }

    /// Indexes a message's body text for search (plain text, or text from
    /// its HTML). Returns whether the message exists.
    pub fn index_body_text(&self, id: MessageId, text: &str) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let n = tx.execute(
            "UPDATE messages_fts SET body_text = ?2 WHERE rowid = ?1",
            params![id.0, text],
        )?;
        if n > 0 {
            set_text_bytes(&tx, id, text.len())?;
        }
        tx.commit()?;
        Ok(n > 0)
    }

    /// Indexes text found without downloading the body (#2052): `text`,
    /// read from the message's text part, for [`TextState::TextPart`], or
    /// nothing for [`TextState::NoText`] (there was no text to index). The
    /// text and the state are written together. A downloaded body's text
    /// wins: `false` (nothing written) if the row is gone, its body is
    /// downloaded, or `state` is neither of those two.
    pub fn index_text_part(
        &self,
        id: MessageId,
        text: &str,
        state: TextState,
    ) -> Result<bool, StoreError> {
        let text = match state {
            TextState::TextPart => text,
            TextState::NoText => "",
            TextState::NotSearched | TextState::WholeBody => return Ok(false),
        };
        let tx = self.write_tx()?;
        let n = tx.execute(
            "UPDATE messages SET text_state = ?2 WHERE id = ?1 AND body_state = 'none'",
            params![id.0, state.code()],
        )?;
        if n == 0 {
            return Ok(false);
        }
        tx.execute(
            "UPDATE messages_fts SET body_text = ?2 WHERE rowid = ?1",
            params![id.0, text],
        )?;
        set_text_bytes(&tx, id, text.len())?;
        tx.commit()?;
        Ok(true)
    }

    /// [`Store::index_text_part`] from a background download (#2052), only
    /// while row `id` still holds the message `identity` names (#503: a
    /// row id or a UID reused meanwhile gets nothing), and with `snippet`
    /// as the list row's preview if it has none yet: IMAP headers give
    /// none. A [`TextState::NoText`] row keeps its snippet. `false`
    /// (nothing written) as for [`Store::index_text_part`], or if the row
    /// holds another message now.
    pub fn index_text_part_for(
        &self,
        id: MessageId,
        identity: RowIdentity<'_>,
        text: &str,
        snippet: &str,
        state: TextState,
    ) -> Result<bool, StoreError> {
        let (text, snippet) = match state {
            TextState::TextPart => (text, snippet),
            TextState::NoText => ("", ""),
            TextState::NotSearched | TextState::WholeBody => return Ok(false),
        };
        let tx = self.write_tx()?;
        // The snippet only where there is none: never over a preview the
        // server or a downloaded body gave.
        const SET: &str = "UPDATE messages SET text_state = ?2, \
             snippet = CASE WHEN snippet = '' THEN ?3 ELSE snippet END \
             WHERE id = ?1 AND body_state = 'none'";
        let n = match identity {
            RowIdentity::Imap {
                folder,
                uidvalidity,
                uid,
            } => tx.execute(
                &format!(
                    "{SET} AND folder_id = ?4 AND uid = ?5 AND EXISTS (SELECT 1 FROM folders f \
                     WHERE f.id = ?4 AND f.uidvalidity = ?6)"
                ),
                params![id.0, state.code(), snippet, folder.0, uid, uidvalidity],
            )?,
            RowIdentity::Jmap { account, email_id } => tx.execute(
                &format!(
                    "{SET} AND EXISTS (SELECT 1 FROM jmap_emails j \
                     JOIN folders f ON f.id = messages.folder_id \
                     WHERE j.message_id = ?1 AND j.email_id = ?4 AND f.account_id = ?5)"
                ),
                params![id.0, state.code(), snippet, email_id, account.0],
            )?,
        };
        if n == 0 {
            return Ok(false);
        }
        tx.execute(
            "UPDATE messages_fts SET body_text = ?2 WHERE rowid = ?1",
            params![id.0, text],
        )?;
        set_text_bytes(&tx, id, text.len())?;
        tx.commit()?;
        Ok(true)
    }

    /// How many messages [`Store::search_messages`] would search with
    /// `filter` without their text (#2052): no body downloaded and no text
    /// indexed ([`TextState::NotSearched`]), or text dropped for the
    /// account's budget (`text_dropped`, #2124), of accounts with a server. Every
    /// field of `filter` but `limit` narrows the count as it narrows a
    /// search. `fts` should hold only terms on the header columns
    /// (`from_text`, `to_text`, `subject`), which every message has indexed:
    /// a word that could be in the body would leave out the very messages
    /// counted here. A message stored in several of the searched folders
    /// counts once, as a search lists it once, and not at all when the text
    /// of one of its copies there is searched.
    pub fn count_unsearched_text(&self, filter: &SearchFilter) -> Result<u64, StoreError> {
        self.count_unsearched(filter, None, false)
    }

    /// The part of [`Store::count_unsearched_text`] whose text was dropped for
    /// the account's budget (`text_dropped`, #2890), with the same filter: a
    /// message is counted here when every one of its unsearched copies in
    /// the scope of `filter` is dropped, at the copy that count counts (its
    /// lowest id). So it never exceeds that count, and the difference is the
    /// messages with a copy whose text is still to come, which a background
    /// download of that copy's folder indexes; a dropped text stays dropped
    /// until the budget has room again.
    pub fn count_dropped_text(&self, filter: &SearchFilter) -> Result<u64, StoreError> {
        self.count_unsearched(filter, None, true)
    }

    /// Like [`Store::count_unsearched_text`], but counts only the rows stored
    /// in `counted` (a folder inside the scope of `filter`), and counts each
    /// of them (#2144): a message whose other copy is unsearched too is
    /// counted here, as indexing this copy takes it off the search's count.
    /// A copy whose text is searched, in any folder of the scope of `filter`
    /// (the account, or every account), still leaves the message out.
    pub fn count_unsearched_text_in(
        &self,
        filter: &SearchFilter,
        counted: FolderId,
    ) -> Result<u64, StoreError> {
        self.count_unsearched(filter, Some(counted), false)
    }

    /// The part of [`Store::count_unsearched_text_in`] whose text was dropped
    /// for the account's budget (#2890), row by row: rows a download of
    /// `counted` won't index, as they stay dropped while the budget is full,
    /// even when another copy of theirs is still to come (that copy's own
    /// folder counts it).
    pub fn count_dropped_text_in(
        &self,
        filter: &SearchFilter,
        counted: FolderId,
    ) -> Result<u64, StoreError> {
        self.count_unsearched(filter, Some(counted), true)
    }

    fn count_unsearched(
        &self,
        filter: &SearchFilter,
        counted: Option<FolderId>,
        dropped_only: bool,
    ) -> Result<u64, StoreError> {
        let mut args: Vec<Value> = Vec::new();
        let conditions = conditions(filter, &mut args);
        let only_folder = match counted {
            Some(folder) => {
                args.push(Value::Integer(folder.0));
                format!(" AND m.folder_id = ?{}", args.len())
            }
            None => String::new(),
        };
        let tie_break = if counted.is_some() {
            ""
        } else {
            " OR c.id < m.id"
        };
        // Copies share their headers, so the match narrows `m` alone.
        let matched = match &filter.fts {
            Some(fts) => {
                args.push(Value::Text(fts.clone()));
                format!(
                    " AND m.id IN (SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?{})",
                    args.len()
                )
            }
            None => String::new(),
        };
        // Only the copy counted above, when its text is the dropped kind
        // (#2890): a subset of the whole count, so the two subtract. For the
        // whole search, a message with any copy still to come (no body, not
        // indexed, not dropped) is to come, whichever copy is counted, so the
        // line and the indexing check (row by row, `counted`) agree on it.
        let dropped = match (dropped_only, counted) {
            (false, _) => String::new(),
            (true, Some(_)) => " AND m.text_dropped = 1".to_owned(),
            (true, None) => format!(
                " AND m.text_dropped = 1 \
                 AND NOT EXISTS (SELECT 1 FROM messages d JOIN folders df ON df.id = d.folder_id \
                   WHERE m.message_id_header IS NOT NULL \
                   AND d.message_id_header = m.message_id_header AND df.account_id = f.account_id \
                   AND d.date = m.date AND d.size = m.size AND d.id <> m.id \
                   AND d.hidden = 0 AND d.deleted = 0{to_come} \
                   AND d.body_state = 'none' AND d.text_state = 0 AND d.text_dropped = 0)",
                to_come = on_rows(&conditions, "d", "df"),
            ),
        };
        // A copy is a row of the same account with the same Message-ID, date
        // and size, as `one_copy_each` groups them. Of a message's unsearched
        // copies, the one with the lowest id is counted.
        let sql = format!(
            "SELECT count(*) FROM messages m JOIN folders f ON f.id = m.folder_id \
             JOIN accounts a ON a.id = f.account_id \
             WHERE ((m.body_state = 'none' AND m.text_state = 0) OR m.text_dropped = 1) \
             AND a.local_only = 0 \
             AND m.hidden = 0 AND m.deleted = 0{outer}{matched}{only_folder}{dropped} \
             AND NOT EXISTS (SELECT 1 FROM messages c JOIN folders cf ON cf.id = c.folder_id \
               WHERE m.message_id_header IS NOT NULL \
               AND c.message_id_header = m.message_id_header AND cf.account_id = f.account_id \
               AND c.date = m.date AND c.size = m.size AND c.id <> m.id \
               AND c.hidden = 0 AND c.deleted = 0{inner} \
               AND (((c.body_state <> 'none' OR c.text_state <> 0) AND c.text_dropped = 0){tie_break}))",
            outer = on_rows(&conditions, "m", "f"),
            inner = on_rows(&conditions, "c", "cf"),
        );
        let n: i64 = self
            .conn
            .query_row(&sql, rusqlite::params_from_iter(args), |r| r.get(0))?;
        narrow(n, "count")
    }

    /// Up to `limit` messages of `folder` whose text was never searched
    /// (#2052): no body downloaded, no text indexed, not hidden or flagged
    /// `\Deleted`, and not of a local-only account (there is no server to
    /// read the text from). Newest first; each row id with its UID.
    pub fn text_candidates(
        &self,
        folder: FolderId,
        limit: u32,
    ) -> Result<Vec<(MessageId, u32)>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT m.id, m.uid FROM messages m JOIN folders f ON f.id = m.folder_id \
             JOIN accounts a ON a.id = f.account_id \
             WHERE m.folder_id = ?1 AND m.text_state = 0 AND m.body_state = 'none' \
             AND m.hidden = 0 AND m.deleted = 0 AND a.local_only = 0 \
             ORDER BY m.internal_date DESC, m.id DESC LIMIT ?2",
        )?;
        let mut rows = stmt.query(params![folder.0, limit])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push((MessageId(r.get(0)?), narrow(r.get(1)?, "uid")?));
        }
        Ok(out)
    }

    /// The headers of `ids` that belong to `account`, newest first (as
    /// [`Store::search_messages`] orders them), for the server's search
    /// matches (#1339). Ids that are gone, hidden, flagged `\Deleted` or in
    /// another account are left out.
    pub fn headers_by_ids(
        &self,
        account: AccountId,
        ids: &[MessageId],
    ) -> Result<Vec<MessageHeader>, StoreError> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(ID_CHUNK) {
            let marks = vec!["?"; chunk.len()].join(", ");
            let sql = format!(
                "SELECT {COLS} FROM messages WHERE id IN ({marks}) \
                 AND hidden = 0 AND deleted = 0 \
                 AND folder_id IN (SELECT id FROM folders WHERE account_id = ?)"
            );
            let args = chunk
                .iter()
                .map(|id| Value::Integer(id.0))
                .chain(std::iter::once(Value::Integer(account.0)));
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(args))?;
            while let Some(r) = rows.next()? {
                out.push(from_row(r)?);
            }
        }
        out.sort_by_key(|h| std::cmp::Reverse((h.details.date, h.id.0)));
        out.dedup_by_key(|h| h.id);
        Ok(out)
    }

    /// The row ids of the messages stored in `folder` under `uids`, in the
    /// order of `uids`; UIDs with no row are left out (#1339).
    pub fn message_ids_for_uids(
        &self,
        folder: FolderId,
        uids: &[u32],
    ) -> Result<Vec<(u32, MessageId)>, StoreError> {
        let mut found = std::collections::HashMap::with_capacity(uids.len());
        for chunk in uids.chunks(ID_CHUNK) {
            let marks = vec!["?"; chunk.len()].join(", ");
            let sql =
                format!("SELECT uid, id FROM messages WHERE folder_id = ? AND uid IN ({marks})");
            let args = std::iter::once(Value::Integer(folder.0))
                .chain(chunk.iter().map(|uid| Value::Integer(i64::from(*uid))));
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(args))?;
            while let Some(r) = rows.next()? {
                let uid: u32 = narrow(r.get(0)?, "uid")?;
                found.insert(uid, MessageId(r.get(1)?));
            }
        }
        Ok(uids
            .iter()
            .filter_map(|uid| found.get(uid).map(|id| (*uid, *id)))
            .collect())
    }
}

/// Ids bound per statement, well under SQLite's variable limit.
const ID_CHUNK: usize = 500;

/// The conditions of `filter` other than its text (`fts`) and `limit`, each
/// starting with ` AND `, with their values pushed onto `args` (numbered
/// `?N`), on messages `{M}` and folders `{F}` ([`on_rows`] names them).
fn conditions(filter: &SearchFilter, args: &mut Vec<Value>) -> String {
    let mut sql = String::new();
    let mut bind = |sql: &mut String, clause: &str, value: Value| {
        args.push(value);
        sql.push_str(&clause.replace('?', &format!("?{}", args.len())));
    };
    if let Some(account) = filter.account {
        bind(
            &mut sql,
            " AND {F}.account_id = ?",
            Value::Integer(account.0),
        );
    }
    if let Some(name) = &filter.account_name {
        bind(
            &mut sql,
            " AND {F}.account_id IN (SELECT id FROM accounts WHERE \
             lower(email) LIKE '%' || lower(?) || '%' ESCAPE '\\' OR \
             lower(display_name) LIKE '%' || lower(?) || '%' ESCAPE '\\' OR \
             lower(shown_name(display_name)) LIKE '%' || lower(?) || '%' ESCAPE '\\')",
            Value::Text(like_literal(name)),
        );
    }
    if let Some(folder) = filter.folder {
        bind(&mut sql, " AND {M}.folder_id = ?", Value::Integer(folder.0));
    }
    if let Some(name) = &filter.folder_name {
        bind(
            &mut sql,
            " AND (lower({F}.display_name) LIKE '%' || lower(?) || '%' ESCAPE '\\'",
            Value::Text(like_literal(name)),
        );
        if let Some(role) = filter.folder_role {
            bind(
                &mut sql,
                " OR {F}.role = ?",
                Value::Text(role.as_str().into()),
            );
        }
        sql.push(')');
    }
    if filter.unread {
        sql.push_str(" AND {M}.seen = 0");
    }
    if filter.flagged {
        sql.push_str(" AND {M}.flagged = 1");
    }
    if filter.has_attachment {
        sql.push_str(" AND {M}.has_attachments = 1");
    }
    // A colour flag: on the server or kept on this device, read by the same
    // scanner as the row's dots (`colour_mask`, #1059), so a message matches
    // `label:N` exactly when its row shows colour N.
    // A cheap `instr` first (#1117 review): a label the scanner accepts is a plain string, so
    // its text is in one of the columns; most rows are skipped before the scanner runs.
    for label in &filter.labels {
        let keyword = Value::Text(label.keyword().to_ascii_lowercase());
        bind(
            &mut sql,
            " AND (instr(lower({M}.keywords_json), ?) > 0",
            keyword.clone(),
        );
        bind(
            &mut sql,
            " OR instr(lower({M}.local_keywords_json), ?) > 0)",
            keyword,
        );
        bind(
            &mut sql,
            " AND ((colour_mask({M}.keywords_json) | colour_mask({M}.local_keywords_json)) & ?) <> 0",
            Value::Integer(i64::from(crate::colour_bit(*label))),
        );
    }
    if let Some(after) = filter.after {
        bind(&mut sql, " AND {M}.date >= ?", Value::Integer(after));
    }
    if let Some(before) = filter.before {
        bind(&mut sql, " AND {M}.date < ?", Value::Integer(before));
    }
    sql
}

/// [`conditions`] on the messages aliased `messages` and the folders
/// aliased `folders`.
fn on_rows(conditions: &str, messages: &str, folders: &str) -> String {
    conditions.replace("{M}", messages).replace("{F}", folders)
}

/// `text` for a LIKE with `ESCAPE '\'`, matched as written (#1667): `\`, `%`
/// and `_` each get a `\` in front, so `in:` and `account:` are a plain
/// substring test, like server search's scope check (`FolderSyncer::in_scope`).
/// Case still folds differently (#1683): SQLite's `lower` and LIKE fold ASCII only,
/// `in_scope` folds all of Unicode.
pub(super) fn like_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}
