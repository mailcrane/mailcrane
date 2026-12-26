//! Local rules (M4-09). See `migrations/0012_rules.sql`.

use super::messages::{from_row, COLS};
use super::narrow;
use crate::{AccountId, FolderId, MessageHeader, MessageId, Store, StoreError};
use rusqlite::{params, OptionalExtension};

/// Row id of a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RuleId(pub i64);

/// What a rule looks at. Text matches are "contains", ignoring case and
/// accents; never a regular expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleCondition {
    /// The sender's name or address contains the text.
    From(String),
    /// A To or Cc name or address contains the text.
    ToCc(String),
    /// The subject contains the text.
    Subject(String),
    /// The message has an attachment.
    HasAttachment,
    /// The List-Id (RFC 2919) contains this (any case, #1366).
    ListId(String),
    /// Older than this many days (only meaningful when running a rule on
    /// existing mail; new mail never matches).
    OlderThanDays(u32),
    /// The From address is exactly this one (normalised: lower case, the
    /// domain as A-labels), never the display name (#3017). Used by the
    /// block list.
    FromAddress(String),
    /// The From address's domain is this one or one of its subdomains
    /// (normalised as for [`RuleCondition::FromAddress`]; #3017).
    FromDomain(String),
}

/// What a rule does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleAction {
    /// Move to a folder of the same account.
    Move(FolderId),
    MarkRead,
    Flag,
    Archive,
    Delete,
}

/// A rule to save.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRule {
    /// `None`: every account.
    pub account_id: Option<AccountId>,
    pub name: String,
    pub enabled: bool,
    /// All conditions must match (`false`: any one).
    pub match_all: bool,
    pub stop_processing: bool,
    pub conditions: Vec<RuleCondition>,
    pub actions: Vec<RuleAction>,
}

/// The stored mail the rule suggestions count (#2332): not hidden, not
/// flagged `\Deleted`, of account `?1` or every account when it is NULL,
/// one row per message. Copies (Gmail's one row per label and All Mail, or a
/// message copied to another folder) are rows of one account with the same
/// Message-ID, date and size, as `messages::one_copy_each` defines them;
/// only the row with `copy_rank = 1` counts.
const ONE_COPY: &str = "WITH c AS (SELECT m.id, m.from_addr, m.from_name, m.list_id, \
    m.subject, m.date, ROW_NUMBER() OVER (PARTITION BY f.account_id, m.message_id_header, \
    CASE WHEN m.message_id_header IS NULL THEN m.id END, m.date, m.size ORDER BY m.id) \
    AS copy_rank FROM messages m JOIN folders f ON f.id = m.folder_id \
    WHERE m.hidden = 0 AND m.deleted = 0 AND (?1 IS NULL OR f.account_id = ?1))";

/// A value stored mail holds, with how often and how recently (#2332): a
/// sender address or a List-Id, for the rule editor's suggestions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleValueStat {
    /// The address (lower-cased as ASCII by SQLite) or the List-Id, as stored.
    pub value: String,
    /// The sender's display name on the newest message; `None` for a List-Id.
    pub name: Option<String>,
    /// Messages holding it, each copy of a message counted once.
    pub messages: u32,
    /// The newest of their dates (Unix seconds).
    pub newest: i64,
}

/// A stored rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub id: RuleId,
    pub position: u32,
    pub rule: NewRule,
    /// Set when the app turned the rule off because a folder it moved mail
    /// to was removed (#323): that folder's name. Cleared when the rule is
    /// edited or turned back on.
    pub missing_folder: Option<String>,
}

fn condition_parts(c: &RuleCondition) -> (&'static str, String) {
    match c {
        RuleCondition::From(v) => ("from", v.clone()),
        RuleCondition::ToCc(v) => ("to_cc", v.clone()),
        RuleCondition::Subject(v) => ("subject", v.clone()),
        RuleCondition::HasAttachment => ("has_attachment", String::new()),
        RuleCondition::ListId(v) => ("list_id", v.clone()),
        RuleCondition::OlderThanDays(d) => ("older_than_days", d.to_string()),
        RuleCondition::FromAddress(v) => ("from_address", v.clone()),
        RuleCondition::FromDomain(v) => ("from_domain", v.clone()),
    }
}

fn condition_from(kind: &str, value: String) -> Result<RuleCondition, StoreError> {
    Ok(match kind {
        "from" => RuleCondition::From(value),
        "to_cc" => RuleCondition::ToCc(value),
        "subject" => RuleCondition::Subject(value),
        "has_attachment" => RuleCondition::HasAttachment,
        "list_id" => RuleCondition::ListId(value),
        "older_than_days" => RuleCondition::OlderThanDays(
            value
                .parse()
                .map_err(|_| StoreError::Corrupt { column: "value" })?,
        ),
        "from_address" => RuleCondition::FromAddress(value),
        "from_domain" => RuleCondition::FromDomain(value),
        _ => return Err(StoreError::Corrupt { column: "kind" }),
    })
}

fn action_parts(a: &RuleAction) -> (&'static str, Option<i64>) {
    match a {
        RuleAction::Move(f) => ("move", Some(f.0)),
        RuleAction::MarkRead => ("mark_read", None),
        RuleAction::Flag => ("flag", None),
        RuleAction::Archive => ("archive", None),
        RuleAction::Delete => ("delete", None),
    }
}

fn action_from(kind: &str, folder: Option<i64>) -> Result<RuleAction, StoreError> {
    Ok(match (kind, folder) {
        ("move", Some(f)) => RuleAction::Move(FolderId(f)),
        ("mark_read", _) => RuleAction::MarkRead,
        ("flag", _) => RuleAction::Flag,
        ("archive", _) => RuleAction::Archive,
        ("delete", _) => RuleAction::Delete,
        _ => return Err(StoreError::Corrupt { column: "kind" }),
    })
}

impl Store {
    fn write_rule_parts(
        tx: &rusqlite::Transaction<'_>,
        id: RuleId,
        rule: &NewRule,
    ) -> Result<(), StoreError> {
        tx.execute(
            "DELETE FROM rule_conditions WHERE rule_id = ?1",
            params![id.0],
        )?;
        tx.execute("DELETE FROM rule_actions WHERE rule_id = ?1", params![id.0])?;
        for (i, c) in rule.conditions.iter().enumerate() {
            let (kind, value) = condition_parts(c);
            tx.execute(
                "INSERT INTO rule_conditions (rule_id, position, kind, value) VALUES (?1, ?2, ?3, ?4)",
                params![id.0, i64::try_from(i).unwrap_or(i64::MAX), kind, value],
            )?;
        }
        for (i, a) in rule.actions.iter().enumerate() {
            let (kind, folder) = action_parts(a);
            tx.execute(
                "INSERT INTO rule_actions (rule_id, position, kind, folder_id) VALUES (?1, ?2, ?3, ?4)",
                params![id.0, i64::try_from(i).unwrap_or(i64::MAX), kind, folder],
            )?;
        }
        Ok(())
    }

    /// Saves a new rule at the end of the list.
    pub fn insert_rule(&self, rule: &NewRule) -> Result<RuleId, StoreError> {
        let tx = self.write_tx()?;
        tx.execute(
            "INSERT INTO rules (account_id, name, position, enabled, match_all, stop_processing) \
             VALUES (?1, ?2, (SELECT COALESCE(max(position), -1) + 1 FROM rules), ?3, ?4, ?5)",
            params![
                rule.account_id.map(|a| a.0),
                rule.name,
                rule.enabled,
                rule.match_all,
                rule.stop_processing
            ],
        )?;
        let id = RuleId(tx.last_insert_rowid());
        Self::write_rule_parts(&tx, id, rule)?;
        tx.commit()?;
        Ok(id)
    }

    /// Replaces a rule's settings, keeping its place. Returns false if it
    /// doesn't exist.
    pub fn update_rule(&self, id: RuleId, rule: &NewRule) -> Result<bool, StoreError> {
        let tx = self.write_tx()?;
        let n = tx.execute(
            "UPDATE rules SET account_id = ?2, name = ?3, enabled = ?4, match_all = ?5, \
             stop_processing = ?6, missing_folder = NULL WHERE id = ?1",
            params![
                id.0,
                rule.account_id.map(|a| a.0),
                rule.name,
                rule.enabled,
                rule.match_all,
                rule.stop_processing
            ],
        )?;
        if n == 0 {
            return Ok(false);
        }
        Self::write_rule_parts(&tx, id, rule)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn delete_rule(&self, id: RuleId) -> Result<(), StoreError> {
        self.conn
            .execute("DELETE FROM rules WHERE id = ?1", params![id.0])?;
        Ok(())
    }

    /// Turns a rule on or off. A rule with no actions left (its only move
    /// went with a removed folder, #323) can't be turned on: that's refused
    /// with `Invalid` and the rule stays off, keeping its note.
    pub fn set_rule_enabled(&self, id: RuleId, enabled: bool) -> Result<(), StoreError> {
        if enabled {
            let actions: Option<i64> = self
                .conn
                .query_row(
                    "SELECT (SELECT COUNT(*) FROM rule_actions WHERE rule_id = r.id) \
                     FROM rules r WHERE r.id = ?1",
                    params![id.0],
                    |r| r.get(0),
                )
                .optional()?;
            if actions == Some(0) {
                return Err(StoreError::Invalid { field: "actions" });
            }
        }
        self.conn.execute(
            "UPDATE rules SET enabled = ?2, \
             missing_folder = CASE WHEN ?2 THEN NULL ELSE missing_folder END WHERE id = ?1",
            params![id.0, enabled],
        )?;
        Ok(())
    }

    /// Moves a rule to `index` in the list (0 = first), shifting the others.
    pub fn move_rule(&self, id: RuleId, index: u32) -> Result<(), StoreError> {
        let tx = self.write_tx()?;
        let mut ids: Vec<i64> = {
            let mut stmt = tx.prepare("SELECT id FROM rules ORDER BY position, id")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        let Some(from) = ids.iter().position(|r| *r == id.0) else {
            return Ok(());
        };
        let moved = ids.remove(from);
        let to = usize::try_from(index).unwrap_or(usize::MAX).min(ids.len());
        ids.insert(to, moved);
        for (pos, rid) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE rules SET position = ?2 WHERE id = ?1",
                params![rid, i64::try_from(pos).unwrap_or(i64::MAX)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// One rule.
    pub fn get_rule(&self, id: RuleId) -> Result<Option<Rule>, StoreError> {
        Ok(self.load_rules(Some(id), None, false)?.into_iter().next())
    }

    /// Every rule, in order (`account`: only the ones for it or for every
    /// account).
    pub fn list_rules(&self, account: Option<AccountId>) -> Result<Vec<Rule>, StoreError> {
        self.load_rules(None, account, account.is_some())
    }

    fn load_rules(
        &self,
        id: Option<RuleId>,
        account: Option<AccountId>,
        filter_account: bool,
    ) -> Result<Vec<Rule>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, account_id, name, position, enabled, match_all, stop_processing, \
             missing_folder FROM rules \
             WHERE (?1 IS NULL OR id = ?1) AND (?3 = 0 OR account_id IS NULL OR account_id = ?2) \
             ORDER BY position, id",
        )?;
        let heads = stmt
            .query_map(
                params![id.map(|r| r.0), account.map(|a| a.0), filter_account],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, bool>(4)?,
                        r.get::<_, bool>(5)?,
                        r.get::<_, bool>(6)?,
                        r.get::<_, Option<String>>(7)?,
                    ))
                },
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let mut conds = self.conn.prepare_cached(
            "SELECT kind, value FROM rule_conditions WHERE rule_id = ?1 ORDER BY position",
        )?;
        let mut acts = self.conn.prepare_cached(
            "SELECT kind, folder_id FROM rule_actions WHERE rule_id = ?1 ORDER BY position",
        )?;
        let mut out = Vec::with_capacity(heads.len());
        for (rid, acc, name, position, enabled, match_all, stop, missing) in heads {
            let conditions = conds
                .query_map(params![rid], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .map(|(k, v)| condition_from(&k, v))
                .collect::<Result<Vec<_>, _>>()?;
            let actions = acts
                .query_map(params![rid], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .map(|(k, f)| action_from(&k, f))
                .collect::<Result<Vec<_>, _>>()?;
            out.push(Rule {
                id: RuleId(rid),
                position: narrow(position, "position")?,
                rule: NewRule {
                    account_id: acc.map(AccountId),
                    name,
                    enabled,
                    match_all,
                    stop_processing: stop,
                    conditions,
                    actions,
                },
                missing_folder: missing,
            });
        }
        Ok(out)
    }

    /// The List-Id of a message.
    pub fn message_list_id(&self, id: MessageId) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT list_id FROM messages WHERE id = ?1",
                params![id.0],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Marks messages outside inbox folders, and ones flagged `\Deleted`
    /// (#519), as looked at (rules only act on new mail in an inbox), and returns the inbox messages still to look
    /// at, oldest row first, with their List-Id.
    pub fn take_rules_pending(
        &self,
        account: AccountId,
    ) -> Result<Vec<(MessageHeader, Option<String>)>, StoreError> {
        self.conn.execute(
            "UPDATE messages SET rules_done = 1 WHERE rules_done = 0 AND folder_id IN \
             (SELECT id FROM folders WHERE account_id = ?1) AND (deleted = 1 OR folder_id IN \
             (SELECT id FROM folders WHERE account_id = ?1 AND COALESCE(role, '') <> 'inbox'))",
            params![account.0],
        )?;
        let cols = prefixed_cols();
        let sql = format!(
            "SELECT {cols}, m.list_id FROM messages m JOIN folders f ON f.id = m.folder_id \
             WHERE f.account_id = ?1 AND f.role = 'inbox' AND m.rules_done = 0 AND m.hidden = 0 AND m.deleted = 0 \
             ORDER BY m.id"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![account.0])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let header = from_row(r)?;
            let list_id: Option<String> = r.get(list_id_at())?;
            out.push((header, list_id));
        }
        Ok(out)
    }

    /// Marks every message of `account` as looked at by the rules, for an
    /// account whose mail the device runs no rules on (JMAP with nothing
    /// blocked, #3017): a later block then bins only mail that came after.
    pub fn mark_rules_done_all(&self, account: AccountId) -> Result<usize, StoreError> {
        let tx = self.write_tx()?;
        let n = tx.execute(
            "UPDATE messages SET rules_done = 1 WHERE rules_done = 0 AND folder_id IN \
             (SELECT id FROM folders WHERE account_id = ?1)",
            params![account.0],
        )?;
        tx.commit()?;
        Ok(n)
    }

    /// Whether rules already handled the message with this Message-ID.
    pub fn rules_seen(
        &self,
        account: AccountId,
        message_id_header: &str,
    ) -> Result<bool, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM rules_seen WHERE account_id = ?1 AND message_id_header = ?2",
                params![account.0, message_id_header],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Records that rules looked at a message.
    pub fn mark_rules_done(
        &self,
        account: AccountId,
        message: MessageId,
        message_id_header: Option<&str>,
    ) -> Result<(), StoreError> {
        let tx = self.write_tx()?;
        tx.execute(
            "UPDATE messages SET rules_done = 1 WHERE id = ?1",
            params![message.0],
        )?;
        if let Some(mid) = message_id_header {
            tx.execute(
                "INSERT OR IGNORE INTO rules_seen (account_id, message_id_header) VALUES (?1, ?2)",
                params![account.0, mid],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The messages of a folder (not hidden or flagged `\Deleted`, #519),
    /// with their List-Id, for
    /// running a rule on existing mail.
    pub fn folder_messages_with_list_id(
        &self,
        folder: FolderId,
    ) -> Result<Vec<(MessageHeader, Option<String>)>, StoreError> {
        let cols = prefixed_cols();
        let sql = format!(
            "SELECT {cols}, m.list_id FROM messages m WHERE m.folder_id = ?1 AND m.hidden = 0 AND m.deleted = 0 \
             ORDER BY m.id"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![folder.0])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let header = from_row(r)?;
            let list_id: Option<String> = r.get(list_id_at())?;
            out.push((header, list_id));
        }
        Ok(out)
    }

    /// Sender addresses of stored mail (not hidden, not flagged `\Deleted`),
    /// of `account`'s folders or every account's, with their message count,
    /// newest date and the name on the newest message (#2332). One grouped
    /// statement; read only. Rows without an address are left out.
    pub fn rule_sender_stats(
        &self,
        account: Option<AccountId>,
    ) -> Result<Vec<RuleValueStat>, StoreError> {
        // SQLite: with one max() aggregate, the bare `from_name` comes from
        // the row holding the maximum (the newest message).
        self.value_stats(
            &format!(
                "{ONE_COPY} SELECT lower(c.from_addr) AS v, COUNT(*), max(c.date), c.from_name \
                 FROM c WHERE c.copy_rank = 1 AND c.from_addr IS NOT NULL GROUP BY v"
            ),
            account,
        )
    }

    /// The List-Ids of stored mail (as for [`Self::rule_sender_stats`]), with
    /// their message count and newest date (#2332). One grouped statement.
    pub fn rule_list_id_stats(
        &self,
        account: Option<AccountId>,
    ) -> Result<Vec<RuleValueStat>, StoreError> {
        self.value_stats(
            &format!(
                "{ONE_COPY} SELECT c.list_id AS v, COUNT(*), max(c.date), NULL \
                 FROM c WHERE c.copy_rank = 1 AND c.list_id IS NOT NULL GROUP BY v"
            ),
            account,
        )
    }

    fn value_stats(
        &self,
        sql: &str,
        account: Option<AccountId>,
    ) -> Result<Vec<RuleValueStat>, StoreError> {
        let mut stmt = self.conn.prepare_cached(sql)?;
        let mut rows = stmt.query(params![account.map(|a| a.0)])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let Some(value) = r.get::<_, Option<String>>(0)? else {
                continue;
            };
            out.push(RuleValueStat {
                value,
                messages: narrow(r.get::<_, i64>(1)?, "messages")?,
                newest: r.get::<_, Option<i64>>(2)?.unwrap_or_default(),
                name: r.get::<_, Option<String>>(3)?,
            });
        }
        Ok(out)
    }

    /// The subjects and dates of the newest `limit` stored messages (as for
    /// [`Self::rule_sender_stats`]), newest first (#2332).
    pub fn rule_recent_subjects(
        &self,
        account: Option<AccountId>,
        limit: u32,
    ) -> Result<Vec<(String, i64)>, StoreError> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "{ONE_COPY} SELECT c.subject, c.date FROM c WHERE c.copy_rank = 1 \
             ORDER BY c.date DESC, c.id DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![account.map(|a| a.0), limit], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// The column after `COLS` in these queries (`m.list_id`): counted, not
/// written down, so a new header column can't shift it (#262 part A2).
fn list_id_at() -> usize {
    COLS.split(',').count()
}

fn prefixed_cols() -> String {
    COLS.split(',')
        .map(|c| format!("m.{}", c.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}
