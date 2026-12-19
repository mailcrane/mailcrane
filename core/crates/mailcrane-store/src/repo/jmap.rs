//! JMAP accounts (M3-04): how they are stored next to IMAP ones. See
//! `migrations/0014_jmap.sql`.

use super::HAS_QUEUED_OP;
use crate::{
    AccountId, Flags, FolderId, FolderRole, MessageId, NewAccount, NewFolder, NewMessageHeader,
    Store, StoreError, VirtualRole,
};
use rusqlite::{params, OptionalExtension};
use std::collections::{HashMap, HashSet};

/// The protocol an account speaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Protocol {
    /// IMAP for mail, SMTP for sending (every account before JMAP).
    Imap,
    /// JMAP, with its session URL (RFC 8620 §2).
    Jmap { session_url: String },
}

/// Where a JMAP folder's own paging reached (#2548): the last email it
/// reached, which loading older mail goes on from (RFC 8620 §5.5 `anchor`),
/// and the oldest `receivedAt` it reached, which rows leaving the folder
/// don't raise. `at_end` once a page came back short.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JmapPaging {
    pub anchor: Option<String>,
    pub received_at: Option<i64>,
    pub at_end: bool,
}

/// What [`Store::upsert_jmap_email_checked`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JmapUpserted {
    /// The row, new or existing.
    pub id: MessageId,
    /// The row has a queued action, so the server's flags were left out (#652),
    /// even if they agree: an Undo can still move the row away from them
    /// (#659). The caller mustn't record the server's
    /// Email state as fully applied: it keeps the old one, so the change is
    /// asked for again once the action is done (#659 review), as IMAP keeps
    /// its `HIGHESTMODSEQ`.
    pub held_back: bool,
}

/// What [`Store::apply_jmap_mailboxes`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JmapMailboxesApplied {
    /// Each saved row: (mailbox id, its folder), in list order. A row whose
    /// mailbox id or path came earlier in the list isn't here.
    pub ids: Vec<(String, FolderId)>,
    /// Folders removed: their mailbox is gone from the list.
    pub removed: Vec<FolderId>,
    /// Folders whose path changed.
    pub renamed: Vec<FolderId>,
    /// Moves queued into the removed folders, undone and dropped (#1430).
    pub dropped: Vec<crate::DroppedOp>,
}

/// A message row that is a JMAP email in one folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JmapRow {
    pub message_id: MessageId,
    pub folder_id: FolderId,
    pub email_id: String,
    pub blob_id: String,
}

impl Store {
    /// Inserts a JMAP account. `a`'s IMAP and SMTP fields aren't used; pass
    /// empty values. Returns the new id.
    pub fn insert_jmap_account(
        &self,
        a: &NewAccount,
        session_url: &str,
    ) -> Result<AccountId, StoreError> {
        self.conn.execute(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username, protocol, jmap_session_url) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'jmap',?10)",
            params![
                a.display_name,
                a.email,
                a.imap_host,
                a.imap_port,
                a.imap_security.as_str(),
                a.smtp_host,
                a.smtp_port,
                a.smtp_security.as_str(),
                a.username,
                session_url
            ],
        )?;
        Ok(AccountId(self.conn.last_insert_rowid()))
    }

    /// The account's protocol, or `None` if there is no such account.
    pub fn account_protocol(&self, account: AccountId) -> Result<Option<Protocol>, StoreError> {
        let row: Option<(String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT protocol, jmap_session_url FROM accounts WHERE id = ?1",
                params![account.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match row {
            None => Ok(None),
            Some((p, _)) if p == "imap" => Ok(Some(Protocol::Imap)),
            Some((p, Some(url))) if p == "jmap" => Ok(Some(Protocol::Jmap { session_url: url })),
            Some(_) => Err(StoreError::Corrupt { column: "protocol" }),
        }
    }

    /// Whether the JMAP account signs in with an API token, sent as a
    /// Bearer token (#1194), rather than its password. `false` for an
    /// account that isn't there.
    pub fn jmap_signs_in_with_token(&self, account: AccountId) -> Result<bool, StoreError> {
        let token: Option<bool> = self
            .conn
            .query_row(
                "SELECT jmap_bearer FROM accounts WHERE id = ?1",
                params![account.0],
                |r| r.get(0),
            )
            .optional()?;
        Ok(token.unwrap_or(false))
    }

    /// Records how the JMAP account signs in (#1194): `token` for an API
    /// token, sent as a Bearer token, else its password.
    pub fn set_jmap_signs_in_with_token(
        &self,
        account: AccountId,
        token: bool,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE accounts SET jmap_bearer = ?2 WHERE id = ?1",
            params![account.0, token],
        )?;
        Ok(())
    }

    /// Records that `folder` is the JMAP mailbox `mailbox_id`.
    pub fn set_jmap_mailbox(&self, folder: FolderId, mailbox_id: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO jmap_mailboxes (folder_id, mailbox_id) VALUES (?1, ?2) \
             ON CONFLICT (folder_id) DO UPDATE SET mailbox_id = excluded.mailbox_id",
            params![folder.0, mailbox_id],
        )?;
        Ok(())
    }

    /// The JMAP mailbox of `folder`, if it is one.
    pub fn jmap_mailbox(&self, folder: FolderId) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT mailbox_id FROM jmap_mailboxes WHERE folder_id = ?1",
                params![folder.0],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Every folder of the account that is a JMAP mailbox: (folder, mailbox id).
    pub fn jmap_mailboxes(
        &self,
        account: AccountId,
    ) -> Result<Vec<(FolderId, String)>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT j.folder_id, j.mailbox_id FROM jmap_mailboxes j \
             JOIN folders f ON f.id = j.folder_id WHERE f.account_id = ?1 ORDER BY j.folder_id",
        )?;
        let rows = stmt.query_map(params![account.0], |r| Ok((FolderId(r.get(0)?), r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Saves the account's whole mailbox list (#1431), in one transaction:
    /// on error nothing changes. Each row is `(mailbox id, folder)`. A
    /// mailbox id never changes (RFC 8621 §2), so a folder already mapped to
    /// a listed id keeps its row, messages and sync state, and only takes the
    /// new path and name; a mapped folder whose id isn't listed any more is
    /// removed as [`Store::delete_folder`] does. A listed id with no folder
    /// yet takes the folder at its path, if that one has no mailbox, or a new
    /// one. A folder with no mailbox that isn't listed is left alone, unless
    /// a mailbox is renamed to its path: then it goes, as the renamed
    /// folder holds the mailbox's mail. Only the first row of a mailbox id
    /// counts, and of a path; a mailbox whose path an earlier row took keeps
    /// its folder as it is. A row whose path holds a NUL is skipped: the
    /// renames use such paths.
    ///
    /// The removals come first, so a mailbox re-created under a deleted one's
    /// name gets a fresh folder, then the renames, in two steps, so mailboxes
    /// that swapped names or moved along a chain never meet on
    /// `UNIQUE (account_id, remote_name)`.
    pub fn apply_jmap_mailboxes(
        &self,
        account: AccountId,
        rows: &[(String, NewFolder)],
    ) -> Result<JmapMailboxesApplied, StoreError> {
        let tx = self.write_tx()?;
        // Only the first row of a mailbox id counts. Every listed id keeps
        // its folder; only the first row of a path is saved.
        let mut seen_ids = HashSet::new();
        let listed: Vec<&(String, NewFolder)> = rows
            .iter()
            .filter(|(id, f)| !f.remote_name.contains('\0') && seen_ids.insert(id.as_str()))
            .collect();
        let mut seen_paths = HashSet::new();
        let rows: Vec<&(String, NewFolder)> = listed
            .iter()
            .copied()
            .filter(|(_, f)| seen_paths.insert(f.remote_name.as_str()))
            .collect();
        // The mapped folders: (folder, mailbox id, path), oldest first.
        let mapped: Vec<(FolderId, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT f.id, j.mailbox_id, f.remote_name FROM jmap_mailboxes j \
                 JOIN folders f ON f.id = j.folder_id WHERE f.account_id = ?1 ORDER BY f.id",
            )?;
            let found = stmt.query_map(params![account.0], |r| {
                Ok((FolderId(r.get(0)?), r.get(1)?, r.get(2)?))
            })?;
            found.collect::<Result<_, _>>()?
        };
        // Each listed id keeps its oldest folder: the user's rules, queued
        // moves and sync history point at it. Any other folder of that id
        // (left by a rename before #1431) and every folder of an id gone
        // from the list go.
        let mut keep: HashMap<&str, FolderId> = HashMap::new();
        for (id, _) in &listed {
            if let Some((folder, _, _)) = mapped.iter().find(|(_, m, _)| m == id) {
                keep.insert(id.as_str(), *folder);
            }
        }
        let kept: HashSet<FolderId> = keep.values().copied().collect();
        let mut removed: Vec<FolderId> = mapped
            .iter()
            .map(|(folder, _, _)| *folder)
            .filter(|folder| !kept.contains(folder))
            .collect();
        let mut dropped = Vec::new();
        for folder in &removed {
            dropped.extend(self.remove_folder(&tx, *folder)?.unwrap_or_default());
        }
        // Renames: every moving folder first steps aside to a path no row
        // has (it holds a NUL), then takes its new one below.
        let mut renamed = Vec::new();
        for (id, f) in &rows {
            let Some(folder) = keep.get(id.as_str()) else {
                continue;
            };
            let moves = mapped
                .iter()
                .any(|(m, _, p)| m == folder && *p != f.remote_name);
            if moves {
                tx.execute(
                    "UPDATE folders SET remote_name = ?2 WHERE id = ?1",
                    params![folder.0, format!("\u{0}jmap-rename-{}", folder.0)],
                )?;
                renamed.push(*folder);
            }
        }
        // A folder still at a renamed one's new path is no listed mailbox's
        // (one with no mailbox, or one whose path an earlier row took): the
        // renamed folder holds that mailbox's mail, so it goes, rather than
        // failing every refresh on the path (#1431 review).
        for (id, f) in &rows {
            let Some(folder) = keep.get(id.as_str()) else {
                continue;
            };
            if !renamed.contains(folder) {
                continue;
            }
            let in_the_way: Option<i64> = tx
                .query_row(
                    "SELECT id FROM folders WHERE account_id = ?1 AND remote_name = ?2",
                    params![account.0, f.remote_name],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(other) = in_the_way.map(FolderId) {
                dropped.extend(self.remove_folder(&tx, other)?.unwrap_or_default());
                removed.push(other);
            }
        }
        // A move whose own folder went too has no messages left to show.
        dropped.retain(|op| !removed.contains(&op.folder_id));
        let mut ids = Vec::with_capacity(rows.len());
        for (id, f) in &rows {
            let folder = match keep.get(id.as_str()) {
                Some(folder) => {
                    // Its sync state stays: the mailbox is the same.
                    tx.execute(
                        "UPDATE folders SET remote_name = ?2, display_name = ?3, delimiter = ?4, \
                         role = ?5, is_subscribed = ?6, selectable = ?7, virtual_role = ?8 \
                         WHERE id = ?1",
                        params![
                            folder.0,
                            f.remote_name,
                            f.display_name,
                            f.delimiter,
                            f.role.map(FolderRole::as_str),
                            f.is_subscribed,
                            f.selectable,
                            f.virtual_role.map(VirtualRole::as_str)
                        ],
                    )?;
                    *folder
                }
                None => {
                    // A folder already at its path has no mailbox: every
                    // mapped one was kept and moved aside, or removed, above.
                    // It keeps its sync state, as a refresh before #1431 did.
                    let new: i64 = tx.query_row(
                        "INSERT INTO folders (account_id, remote_name, display_name, delimiter, \
                         role, uidvalidity, uidnext, highestmodseq, is_subscribed, selectable, \
                         virtual_role) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) \
                         ON CONFLICT (account_id, remote_name) DO UPDATE SET \
                           display_name = excluded.display_name, delimiter = excluded.delimiter, \
                           role = excluded.role, is_subscribed = excluded.is_subscribed, \
                           selectable = excluded.selectable, virtual_role = excluded.virtual_role \
                         RETURNING id",
                        params![
                            account.0,
                            f.remote_name,
                            f.display_name,
                            f.delimiter,
                            f.role.map(FolderRole::as_str),
                            f.uidvalidity,
                            f.uidnext,
                            f.highestmodseq,
                            f.is_subscribed,
                            f.selectable,
                            f.virtual_role.map(VirtualRole::as_str)
                        ],
                        |r| r.get(0),
                    )?;
                    FolderId(new)
                }
            };
            tx.execute(
                "INSERT INTO jmap_mailboxes (folder_id, mailbox_id) VALUES (?1, ?2) \
                 ON CONFLICT (folder_id) DO UPDATE SET mailbox_id = excluded.mailbox_id",
                params![folder.0, id],
            )?;
            ids.push((id.clone(), folder));
        }
        tx.commit()?;
        Ok(JmapMailboxesApplied {
            ids,
            removed,
            renamed,
            dropped,
        })
    }

    /// The stored state string for a data type ("Email", "Mailbox").
    pub fn jmap_state(&self, account: AccountId, kind: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT state FROM jmap_state WHERE account_id = ?1 AND type = ?2",
                params![account.0, kind],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn set_jmap_state(
        &self,
        account: AccountId,
        kind: &str,
        state: &str,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO jmap_state (account_id, type, state) VALUES (?1, ?2, ?3) \
             ON CONFLICT (account_id, type) DO UPDATE SET state = excluded.state",
            params![account.0, kind, state],
        )?;
        Ok(())
    }

    pub fn clear_jmap_state(&self, account: AccountId, kind: &str) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM jmap_state WHERE account_id = ?1 AND type = ?2",
            params![account.0, kind],
        )?;
        Ok(())
    }

    /// Stores a JMAP email in `header.folder_id`: inserts a row with the
    /// folder's next per-folder number if it isn't there yet, or else
    /// updates only its flags and keywords (so threading and the cached body
    /// are kept). `header.uid` is ignored. A High or Low `priority` (#264) is
    /// written in the same transaction (#1326), so a new row is never left
    /// without it. Normal is never written: a new row is Normal already, and a
    /// stored row keeps the priority it has, so a later `Email/get` missing
    /// the header values can't lower it.
    pub fn upsert_jmap_email(
        &self,
        header: &NewMessageHeader,
        email_id: &str,
        blob_id: &str,
        priority: crate::Priority,
    ) -> Result<MessageId, StoreError> {
        Ok(self
            .upsert_jmap_email_checked(header, email_id, blob_id, priority)?
            .id)
    }

    /// [`Store::upsert_jmap_email`], also saying whether a flag change was
    /// held back for a queued action.
    pub fn upsert_jmap_email_checked(
        &self,
        header: &NewMessageHeader,
        email_id: &str,
        blob_id: &str,
        priority: crate::Priority,
    ) -> Result<JmapUpserted, StoreError> {
        self.upsert_jmap_email_listed(header, email_id, blob_id, priority, false)
    }

    /// [`Store::upsert_jmap_email_checked`]; with `list_new`, a row it
    /// inserts is also listed as a server search's row
    /// ([`Self::mark_jmap_search_rows`]) in the same transaction, so a
    /// failure leaves neither (#2535 review). A row already there keeps its
    /// listing as it is.
    pub fn upsert_jmap_email_listed(
        &self,
        header: &NewMessageHeader,
        email_id: &str,
        blob_id: &str,
        priority: crate::Priority,
        list_new: bool,
    ) -> Result<JmapUpserted, StoreError> {
        let tx = self.write_tx()?;
        let mut held_back = false;
        let existing: Option<i64> = tx
            .query_row(
                "SELECT m.id FROM messages m JOIN jmap_emails j ON j.message_id = m.id \
                 WHERE m.folder_id = ?1 AND j.email_id = ?2",
                params![header.folder_id.0, email_id],
                |r| r.get(0),
            )
            .optional()?;
        let id = if let Some(id) = existing {
            let f: &Flags = &header.flags;
            // Not over a queued action's local change: the server hasn't seen
            // it yet, so its flags are stale (#652), as the IMAP path does
            // (`apply_remote_changes`). The replay's own `Email/set` brings a
            // later change with the final flags. A change left out is reported, so
            // the caller keeps its Email state (#659 review).
            let row = params![
                id,
                f.seen,
                f.flagged,
                f.answered,
                f.draft,
                f.deleted,
                header.keywords_json
            ];
            // Held even when the flags already agree: an Undo can still put the
            // row back away from them (#659 oracle, as `apply_remote_changes`).
            held_back = tx.query_row(
                &format!(
                    "SELECT EXISTS (SELECT 1 FROM messages WHERE id = ?1 AND {HAS_QUEUED_OP})"
                ),
                params![id],
                |r| r.get(0),
            )?;
            tx.execute(
                &format!(
                    "UPDATE messages SET seen = ?2, flagged = ?3, answered = ?4, draft = ?5, \
                     deleted = ?6, keywords_json = ?7 WHERE id = ?1 AND NOT {HAS_QUEUED_OP}"
                ),
                row,
            )?;
            // An email's attachments never change (RFC 8621 §4.1), but a row
            // stored before #1441 has no names yet.
            if let Some(names) = &header.attachment_names {
                super::messages::index_header_attachment_names(&tx, MessageId(id), names)?;
            }
            MessageId(id)
        } else {
            let uid: i64 = tx.query_row(
                "SELECT COALESCE(uidnext, 1) FROM folders WHERE id = ?1",
                params![header.folder_id.0],
                |r| r.get(0),
            )?;
            let uid32 =
                u32::try_from(uid).map_err(|_| StoreError::Corrupt { column: "uidnext" })?;
            tx.execute(
                // Not `uidvalidity`: only `mark_folder_synced` marks the
                // folder synced, once its first sync has finished (#1327).
                "UPDATE folders SET uidnext = ?2 WHERE id = ?1",
                params![header.folder_id.0, uid.saturating_add(1)],
            )?;
            let row = NewMessageHeader {
                uid: uid32,
                ..header.clone()
            };
            // Same statement as an IMAP insert, through the store's own upsert.
            let id = Self::upsert_header_in(&tx, &row)?;
            tx.execute(
                "INSERT INTO jmap_emails (message_id, email_id, blob_id) VALUES (?1, ?2, ?3)",
                params![id.0, email_id, blob_id],
            )?;
            if list_new {
                tx.execute(
                    "INSERT OR IGNORE INTO jmap_search_rows (message_id) VALUES (?1)",
                    params![id.0],
                )?;
            }
            id
        };
        // Also over a stored row: that puts back a priority an earlier
        // version lost when its separate write failed (#1326).
        if priority != crate::Priority::Normal {
            tx.execute(
                "UPDATE messages SET priority = ?2 WHERE id = ?1 AND priority <> ?2",
                params![id.0, priority.as_str()],
            )?;
        }
        tx.commit()?;
        Ok(JmapUpserted { id, held_back })
    }

    /// Every row of the JMAP email in the account's folders.
    pub fn jmap_rows(
        &self,
        account: AccountId,
        email_id: &str,
    ) -> Result<Vec<JmapRow>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT m.id, m.folder_id, j.email_id, j.blob_id FROM jmap_emails j \
             JOIN messages m ON m.id = j.message_id JOIN folders f ON f.id = m.folder_id \
             WHERE f.account_id = ?1 AND j.email_id = ?2",
        )?;
        let rows = stmt.query_map(params![account.0, email_id], |r| {
            Ok(JmapRow {
                message_id: MessageId(r.get(0)?),
                folder_id: FolderId(r.get(1)?),
                email_id: r.get(2)?,
                blob_id: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The JMAP email a message row is, if any.
    pub fn jmap_row(&self, message: MessageId) -> Result<Option<JmapRow>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT m.id, m.folder_id, j.email_id, j.blob_id FROM jmap_emails j \
                 JOIN messages m ON m.id = j.message_id WHERE m.id = ?1",
                params![message.0],
                |r| {
                    Ok(JmapRow {
                        message_id: MessageId(r.get(0)?),
                        folder_id: FolderId(r.get(1)?),
                        email_id: r.get(2)?,
                        blob_id: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// Deletes message rows (with their bodies, by cascade). Returns how many.
    pub fn delete_message_rows(&self, ids: &[MessageId]) -> Result<usize, StoreError> {
        let tx = self.write_tx()?;
        let mut n = 0usize;
        for id in ids {
            n = n.saturating_add(tx.execute("DELETE FROM messages WHERE id = ?1", params![id.0])?);
        }
        tx.commit()?;
        Ok(n)
    }

    /// How many messages the folder holds locally.
    pub fn count_folder_messages(&self, folder: FolderId) -> Result<u64, StoreError> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM messages WHERE folder_id = ?1",
            params![folder.0],
            |r| r.get(0),
        )?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Forgets the folder's local copy: deletes its messages and clears its
    /// sync state, so the next sync starts over. For a JMAP server that
    /// can't say what changed (`cannotCalculateChanges`, RFC 8620 §5.2).
    /// The folder's queued actions go too, and are returned so the user can
    /// be told: they're keyed by the local rows deleted here, whose ids and
    /// UIDs the refill reuses for other emails (#517).
    pub fn forget_folder(&self, folder: FolderId) -> Result<Vec<crate::DroppedOp>, StoreError> {
        let tx = self.write_tx()?;
        let dropped = super::pending_ops::take_folder_ops(&tx, folder)?;
        // A refill may not load its message again (older than the newest), and it can't be told
        // from a delete: those colour hides go after the age limit only, and aren't taken over
        // by a copy in another folder (#1261). Hides orphaned before keep their stamp.
        tx.execute(
        "UPDATE local_colour_hidden SET reset_orphan = 1 WHERE folder_id = ?1 AND orphaned_at IS NULL",
        params![folder.0],
    )?;
        tx.execute(
            "DELETE FROM messages WHERE folder_id = ?1",
            params![folder.0],
        )?;
        tx.execute(
            "UPDATE local_colour_hidden SET orphaned_at = CAST(strftime('%s', 'now') AS INTEGER) \
         WHERE folder_id = ?1 AND orphaned_at IS NULL",
            params![folder.0],
        )?;
        tx.execute(
            "UPDATE folders SET uidvalidity = NULL, uidnext = NULL, highestmodseq = NULL, \
             first_sync_failures = 0 WHERE id = ?1",
            params![folder.0],
        )?;
        // Its paging starts over with the first sync (#2548).
        tx.execute(
            "DELETE FROM jmap_paging WHERE folder_id = ?1",
            params![folder.0],
        )?;
        tx.commit()?;
        Ok(dropped)
    }

    /// Marks a JMAP folder as synced once, when its first sync has stored
    /// every email it fetched. Storing an email doesn't, so a first sync cut
    /// off part way runs again (#1327). The first mark sets the folder's count
    /// of failed first syncs back to 0 (#1347); marking a folder marked already,
    /// as a first sync run again does, keeps it, since it then counts that
    /// folder's catch-ups that make no progress (#1912).
    pub fn mark_folder_synced(&self, folder: FolderId) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE folders SET uidvalidity = COALESCE(uidvalidity, 1), uidnext = COALESCE(uidnext, 1), \
             first_sync_failures = CASE WHEN uidvalidity IS NULL THEN 0 ELSE first_sync_failures END \
             WHERE id = ?1",
            params![folder.0],
        )?;
        Ok(())
    }

    /// Which of `ids` the folder already holds a row for (#1347): a first
    /// sync fetches only the others, so a run cut off part way continues
    /// where it stopped. In chunks within SQLite's variable limit.
    pub fn jmap_ids_in_folder(
        &self,
        folder: FolderId,
        ids: &[String],
    ) -> Result<std::collections::HashSet<String>, StoreError> {
        let mut held = std::collections::HashSet::new();
        for chunk in ids.chunks(500) {
            let marks = vec!["?"; chunk.len()].join(",");
            let mut stmt = self.conn.prepare(&format!(
                "SELECT j.email_id FROM jmap_emails j JOIN messages m ON m.id = j.message_id \
                 WHERE m.folder_id = ?1 AND j.email_id IN ({marks})"
            ))?;
            let args = std::iter::once(rusqlite::types::Value::Integer(folder.0)).chain(
                chunk
                    .iter()
                    .map(|id| rusqlite::types::Value::Text(id.clone())),
            );
            for id in stmt.query_map(rusqlite::params_from_iter(args), |r| r.get::<_, String>(0))? {
                held.insert(id?);
            }
        }
        Ok(held)
    }

    /// Lists `rows` as stored by a server search (#1572 review), so loading
    /// older mail leaves them out of its position
    /// ([`Self::count_jmap_search_rows`]).
    pub fn mark_jmap_search_rows(&self, rows: &[MessageId]) -> Result<(), StoreError> {
        let mut stmt = self
            .conn
            .prepare_cached("INSERT OR IGNORE INTO jmap_search_rows (message_id) VALUES (?1)")?;
        for row in rows {
            stmt.execute([row.0])?;
        }
        Ok(())
    }

    /// Takes `rows` off the server search's list: a sync or a load of older
    /// mail stored them in their own turn (#1572 review).
    pub fn unmark_jmap_search_rows(&self, rows: &[MessageId]) -> Result<(), StoreError> {
        let mut stmt = self
            .conn
            .prepare_cached("DELETE FROM jmap_search_rows WHERE message_id = ?1")?;
        for row in rows {
            stmt.execute([row.0])?;
        }
        Ok(())
    }

    /// Takes `folder`'s rows of `email_ids` off the server search's list: a
    /// sync's page reached them where they are, though it stored nothing
    /// for them as the folder held them (#1572 self-review).
    pub fn unmark_jmap_search_emails(
        &self,
        folder: FolderId,
        email_ids: &[String],
    ) -> Result<(), StoreError> {
        for chunk in email_ids.chunks(500) {
            let marks = vec!["?"; chunk.len()].join(",");
            let args = std::iter::once(rusqlite::types::Value::Integer(folder.0)).chain(
                chunk
                    .iter()
                    .map(|id| rusqlite::types::Value::Text(id.clone())),
            );
            self.conn.execute(
                &format!(
                    "DELETE FROM jmap_search_rows WHERE message_id IN \
                     (SELECT j.message_id FROM jmap_emails j JOIN messages m ON m.id = j.message_id \
                      WHERE m.folder_id = ?1 AND j.email_id IN ({marks}))"
                ),
                rusqlite::params_from_iter(args),
            )?;
        }
        Ok(())
    }

    /// The oldest `internal_date` (`receivedAt`) of `folder`'s rows that
    /// aren't on the server search's list: where the folder's own paging
    /// has reached. `None` for a folder with no such row (#1572 self-review).
    /// A row with no date (0) is left out, as it says nothing of where the
    /// paging reached (#2554 review).
    pub fn jmap_paged_floor(&self, folder: FolderId) -> Result<Option<i64>, StoreError> {
        Ok(self.conn.query_row(
            "SELECT MIN(m.internal_date) FROM messages m WHERE m.folder_id = ?1 \
             AND m.internal_date > 0 AND NOT EXISTS (SELECT 1 FROM jmap_search_rows s WHERE s.message_id = m.id)",
            [folder.0],
            |r| r.get(0),
        )?)
    }

    /// Where `folder`'s own paging reached; `None` for a folder whose first
    /// sync ran before schema v71, or since it was forgotten (#2548).
    pub fn jmap_paging(&self, folder: FolderId) -> Result<Option<JmapPaging>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT anchor, received_at, at_end FROM jmap_paging WHERE folder_id = ?1",
                [folder.0],
                |r| {
                    Ok(JmapPaging {
                        anchor: r.get(0)?,
                        received_at: r.get(1)?,
                        at_end: r.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    /// Sets where `folder`'s own paging reached (#2548).
    pub fn set_jmap_paging(&self, folder: FolderId, paging: &JmapPaging) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO jmap_paging (folder_id, anchor, received_at, at_end) \
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT (folder_id) DO UPDATE SET \
             anchor = excluded.anchor, received_at = excluded.received_at, \
             at_end = excluded.at_end",
            params![folder.0, paging.anchor, paging.received_at, paging.at_end],
        )?;
        Ok(())
    }

    /// The oldest `internal_date` (`receivedAt`) of `folder`'s rows for
    /// `email_ids`; `None` when it holds none of them (#2548). A row with no
    /// date (0, a `receivedAt` missing or unreadable) is left out: it would
    /// sink the paging's date to 1970 (#2554 review).
    pub fn jmap_oldest_date_of(
        &self,
        folder: FolderId,
        email_ids: &[String],
    ) -> Result<Option<i64>, StoreError> {
        let mut oldest: Option<i64> = None;
        for chunk in email_ids.chunks(500) {
            let marks = vec!["?"; chunk.len()].join(",");
            let args = std::iter::once(rusqlite::types::Value::Integer(folder.0)).chain(
                chunk
                    .iter()
                    .map(|id| rusqlite::types::Value::Text(id.clone())),
            );
            let date: Option<i64> = self.conn.query_row(
                &format!(
                    "SELECT MIN(m.internal_date) FROM messages m \
                     JOIN jmap_emails j ON j.message_id = m.id \
                     WHERE m.folder_id = ?1 AND m.internal_date > 0 \
                     AND j.email_id IN ({marks})"
                ),
                rusqlite::params_from_iter(args),
                |r| r.get(0),
            )?;
            oldest = match (oldest, date) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        Ok(oldest)
    }

    /// The newest `internal_date` (`receivedAt`) of any of `folder`'s
    /// rows, listed or not; `None` for an empty folder (#2535 self-review).
    pub fn jmap_newest_date(&self, folder: FolderId) -> Result<Option<i64>, StoreError> {
        Ok(self.conn.query_row(
            "SELECT MAX(internal_date) FROM messages WHERE folder_id = ?1",
            [folder.0],
            |r| r.get(0),
        )?)
    }

    /// How many of `folder`'s rows a server search stored and no sync or
    /// load of older mail has stored since (#1572 review).
    pub fn count_jmap_search_rows(&self, folder: FolderId) -> Result<u64, StoreError> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM jmap_search_rows s JOIN messages m ON m.id = s.message_id \
             WHERE m.folder_id = ?1",
            [folder.0],
            |r| r.get(0),
        )?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Counts one more first sync of the folder that failed for a reason
    /// that is the batch's fault, and returns the count (#1347).
    pub fn bump_first_sync_failures(&self, folder: FolderId) -> Result<u32, StoreError> {
        let n: Option<i64> = self
            .conn
            .query_row(
                "UPDATE folders SET first_sync_failures = first_sync_failures + 1 \
                 WHERE id = ?1 RETURNING first_sync_failures",
                params![folder.0],
                |r| r.get(0),
            )
            .optional()?;
        Ok(n.map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)))
    }

    /// Sets the folder's count of failed first syncs back to 0: a run that
    /// stored mail made progress (#1347).
    pub fn reset_first_sync_failures(&self, folder: FolderId) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE folders SET first_sync_failures = 0 WHERE id = ?1",
            params![folder.0],
        )?;
        Ok(())
    }

    /// The folder's count of failed first syncs (#1347).
    pub fn first_sync_failures(&self, folder: FolderId) -> Result<u32, StoreError> {
        let n: Option<i64> = self
            .conn
            .query_row(
                "SELECT first_sync_failures FROM folders WHERE id = ?1",
                params![folder.0],
                |r| r.get(0),
            )
            .optional()?;
        Ok(n.map_or(0, |n| u32::try_from(n).unwrap_or(0)))
    }

    /// The highest message id and the newest `internal_date` the folder
    /// holds, `None` for an empty folder (#1347). Taken before a first sync
    /// runs, for [`Store::ack_filled_gap`].
    pub fn folder_mark(&self, folder: FolderId) -> Result<Option<(i64, i64)>, StoreError> {
        Ok(self.conn.query_row(
            "SELECT max(id), max(internal_date) FROM messages WHERE folder_id = ?1",
            params![folder.0],
            |r| Ok(r.get::<_, Option<i64>>(0)?.zip(r.get::<_, Option<i64>>(1)?)),
        )?)
    }

    /// Records as acknowledged, in the account's `notified`, the unread rows
    /// a first sync stored (ids above `mark.0`) that are no newer than the
    /// newest message the folder held before it (`mark.1`): they filled a
    /// gap, they didn't arrive (#1347, #1348). An existing key keeps its
    /// state. Newer rows still notify.
    pub fn ack_filled_gap(
        &self,
        account: AccountId,
        folder: FolderId,
        mark: (i64, i64),
        now: i64,
    ) -> Result<usize, StoreError> {
        Ok(self.conn.execute(
            "INSERT OR IGNORE INTO notified (account_id, key, notified_at) \
             SELECT ?1, COALESCE(m.message_id_header, 'uid:' || m.folder_id || ':' || m.uid), ?5 \
             FROM messages m WHERE m.folder_id = ?2 AND m.id > ?3 AND m.internal_date <= ?4 \
             AND m.seen = 0",
            params![account.0, folder.0, mark.0, mark.1, now],
        )?)
    }
}
