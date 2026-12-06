//! Running a search (M4-03). The core builds the FTS5 expression (every
//! user term quoted) and the filters; this runs them with bound parameters.

use super::messages::{from_row, one_copy_each, COLS};
use super::narrow;
use crate::{
    AccountId, ColourLabel, FolderId, FolderRole, MessageHeader, MessageId, Store, StoreError,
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
        let mut sql = String::from(
            "SELECT m.*, {RANK} FROM messages m JOIN folders f ON f.id = m.folder_id \
             WHERE m.hidden = 0 AND m.deleted = 0",
        );
        let mut args: Vec<Value> = Vec::new();
        let mut bind = |sql: &mut String, clause: &str, value: Value| {
            args.push(value);
            sql.push_str(&clause.replace('?', &format!("?{}", args.len())));
        };
        if let Some(account) = filter.account {
            bind(&mut sql, " AND f.account_id = ?", Value::Integer(account.0));
        }
        if let Some(name) = &filter.account_name {
            bind(
                &mut sql,
                " AND f.account_id IN (SELECT id FROM accounts WHERE \
                 lower(email) LIKE '%' || lower(?) || '%' ESCAPE '\\' OR \
                 lower(display_name) LIKE '%' || lower(?) || '%' ESCAPE '\\')",
                Value::Text(like_literal(name)),
            );
        }
        if let Some(folder) = filter.folder {
            bind(&mut sql, " AND m.folder_id = ?", Value::Integer(folder.0));
        }
        if let Some(name) = &filter.folder_name {
            bind(
                &mut sql,
                " AND (lower(f.display_name) LIKE '%' || lower(?) || '%' ESCAPE '\\'",
                Value::Text(like_literal(name)),
            );
            if let Some(role) = filter.folder_role {
                bind(
                    &mut sql,
                    " OR f.role = ?",
                    Value::Text(role.as_str().into()),
                );
            }
            sql.push(')');
        }
        if let Some(fts) = &filter.fts {
            bind(
                &mut sql,
                " AND m.id IN (SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?)",
                Value::Text(fts.clone()),
            );
        }
        if filter.unread {
            sql.push_str(" AND m.seen = 0");
        }
        if filter.flagged {
            sql.push_str(" AND m.flagged = 1");
        }
        if filter.has_attachment {
            sql.push_str(" AND m.has_attachments = 1");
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
                " AND (instr(lower(m.keywords_json), ?) > 0",
                keyword.clone(),
            );
            bind(
                &mut sql,
                " OR instr(lower(m.local_keywords_json), ?) > 0)",
                keyword,
            );
            bind(
                &mut sql,
                " AND ((colour_mask(m.keywords_json) | colour_mask(m.local_keywords_json)) & ?) <> 0",
                Value::Integer(i64::from(crate::colour_bit(*label))),
            );
        }
        if let Some(after) = filter.after {
            bind(&mut sql, " AND m.date >= ?", Value::Integer(after));
        }
        if let Some(before) = filter.before {
            bind(&mut sql, " AND m.date < ?", Value::Integer(before));
        }
        let mut tail = String::new();
        bind(
            &mut tail,
            "ORDER BY m.date DESC, m.id DESC LIMIT ?",
            Value::Integer(i64::from(filter.limit)),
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
        let n = self.conn.execute(
            "UPDATE messages_fts SET body_text = ?2 WHERE rowid = ?1",
            params![id.0, text],
        )?;
        Ok(n > 0)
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
