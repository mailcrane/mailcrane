use super::{narrow, unread_moving_into};
use crate::{AccountId, Folder, FolderId, FolderRole, NewFolder, Store, StoreError, VirtualRole};
use rusqlite::{params, OptionalExtension, Row};

fn from_row(r: &Row<'_>) -> Result<Folder, StoreError> {
    let role: Option<String> = r.get(5)?;
    let virtual_role: Option<String> = r.get(11)?;
    Ok(Folder {
        id: FolderId(r.get(0)?),
        details: NewFolder {
            account_id: AccountId(r.get(1)?),
            remote_name: r.get(2)?,
            display_name: r.get(3)?,
            delimiter: r.get(4)?,
            role: role.as_deref().map(FolderRole::parse).transpose()?,
            uidvalidity: r.get(6)?,
            uidnext: r.get(7)?,
            highestmodseq: r.get(8)?,
            is_subscribed: narrow::<u8>(r.get(9)?, "is_subscribed")? != 0,
            selectable: narrow::<u8>(r.get(10)?, "selectable")? != 0,
            virtual_role: virtual_role.as_deref().and_then(VirtualRole::parse),
        },
    })
}

impl Store {
    /// Inserts the folder or, if `(account, remote_name)` exists, updates it.
    pub fn upsert_folder(&self, f: &NewFolder) -> Result<FolderId, StoreError> {
        let id: i64 = self.conn.query_row(
            "INSERT INTO folders (account_id, remote_name, display_name, delimiter, role, \
             uidvalidity, uidnext, highestmodseq, is_subscribed, selectable, virtual_role) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) \
             ON CONFLICT (account_id, remote_name) DO UPDATE SET \
               display_name = excluded.display_name, delimiter = excluded.delimiter, \
               role = excluded.role, uidvalidity = excluded.uidvalidity, \
               uidnext = excluded.uidnext, highestmodseq = excluded.highestmodseq, \
               is_subscribed = excluded.is_subscribed, selectable = excluded.selectable, \
               virtual_role = excluded.virtual_role \
             RETURNING id",
            params![
                f.account_id.0,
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
        Ok(FolderId(id))
    }

    /// Upserts every folder in one transaction: either all are saved or,
    /// on error, none are.
    pub fn upsert_folders(&self, folders: &[NewFolder]) -> Result<Vec<FolderId>, StoreError> {
        let tx = self.write_tx()?;
        let mut ids = Vec::with_capacity(folders.len());
        for f in folders {
            ids.push(self.upsert_folder(f)?);
        }
        tx.commit()?;
        Ok(ids)
    }

    /// Gives folders new names, all in one transaction (M4-22): each
    /// `(folder, remote_name, display_name)`. A folder's messages and sync
    /// state stay with it. On error nothing changes, for example when a new
    /// name is taken in the account.
    pub fn rename_folders(&self, renames: &[(FolderId, String, String)]) -> Result<(), StoreError> {
        let tx = self.write_tx()?;
        for (id, remote, display) in renames {
            let n = self.conn.execute(
                "UPDATE folders SET remote_name = ?2, display_name = ?3 WHERE id = ?1",
                params![id.0, remote, display],
            )?;
            if n == 0 {
                return Err(StoreError::Invalid { field: "folder" });
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Deletes a folder and, with it, its messages and everything else
    /// stored for it (M4-22). Rules that moved mail to it are turned off
    /// with a note (#323), and moves queued into it are undone (#1430).
    /// Returns whether it existed.
    pub fn delete_folder(&self, id: FolderId) -> Result<bool, StoreError> {
        Ok(self.delete_folder_reporting(id)?.is_some())
    }

    /// [`Store::delete_folder`], returning the moves queued into the folder
    /// that it undid and dropped, so the user can be told (#1430); `None` if
    /// the folder doesn't exist (then nothing is changed).
    pub fn delete_folder_reporting(
        &self,
        id: FolderId,
    ) -> Result<Option<Vec<crate::DroppedOp>>, StoreError> {
        let tx = self.write_tx()?;
        let dropped = self.remove_folder(&tx, id)?;
        if dropped.is_none() {
            // Rolled back: no folder, nothing changed.
            return Ok(None);
        }
        tx.commit()?;
        Ok(dropped)
    }

    /// Removes one folder inside the caller's transaction `tx`. Moves queued
    /// into it are undone and dropped first, and returned (#1430): the
    /// `dest_folder_id` cascade would leave their messages hidden. Every
    /// rule with an action pointing at it is turned off and remembers the
    /// folder's name (`rules.missing_folder`); the action itself goes with
    /// the folder, as a move needs a folder. `None` if there was no such
    /// folder.
    pub(crate) fn remove_folder(
        &self,
        tx: &rusqlite::Transaction<'_>,
        id: FolderId,
    ) -> Result<Option<Vec<crate::DroppedOp>>, StoreError> {
        let dropped = super::pending_ops::take_ops_into(tx, id, false)?;
        self.conn.execute(
            "UPDATE rules SET enabled = 0, \
             missing_folder = (SELECT display_name FROM folders WHERE id = ?1) \
             WHERE id IN (SELECT rule_id FROM rule_actions WHERE folder_id = ?1)",
            params![id.0],
        )?;
        let n = self
            .conn
            .execute("DELETE FROM folders WHERE id = ?1", params![id.0])?;
        Ok((n > 0).then_some(dropped))
    }

    /// Saves a folder list from the server in one transaction (#323):
    /// `renames` first (standard folders found again under a new name), then
    /// `rows` upserted, then `removed` taken out as [`Store::delete_folder`]
    /// does. Returns the ids of `rows`, in order, and the moves queued into
    /// the removed folders that it undid and dropped, oldest first per
    /// folder (#1430). `unselectable` folders are kept, with every other
    /// column, but marked not selectable (#2480). The moves queued into a
    /// folder that this call turns not selectable, by `unselectable` or by a
    /// row saved with `selectable: false`, are undone and dropped too
    /// (#2513): they would fail at every replay. A move that had already
    /// copied stays queued and finishes, as undoing it would leave the
    /// message in both folders. A folder already not selectable drops
    /// nothing more: the core queues no move into it (#2513). On error nothing changes.
    pub fn apply_folder_list(
        &self,
        renames: &[(FolderId, String, String)],
        rows: &[NewFolder],
        removed: &[FolderId],
        unselectable: &[FolderId],
    ) -> Result<(Vec<FolderId>, Vec<crate::DroppedOp>), StoreError> {
        let tx = self.write_tx()?;
        let mut dropped = Vec::new();
        for id in unselectable {
            let n = self.conn.execute(
                "UPDATE folders SET selectable = 0 WHERE id = ?1 AND selectable <> 0",
                params![id.0],
            )?;
            if n > 0 {
                dropped.extend(super::pending_ops::take_ops_into(&tx, *id, true)?);
            }
        }
        for (id, remote, display) in renames {
            self.conn.execute(
                "UPDATE folders SET remote_name = ?2, display_name = ?3 WHERE id = ?1",
                params![id.0, remote, display],
            )?;
        }
        let mut ids = Vec::with_capacity(rows.len());
        for f in rows {
            // A folder the server now flags `\Noselect` can't be moved into
            // either: its queued moves go as for an unselectable one (#2513).
            // The lookup uses `upsert_folder`'s conflict key (account, name).
            let was_selectable: Option<bool> = if f.selectable {
                None
            } else {
                self.conn
                    .query_row(
                        "SELECT selectable <> 0 FROM folders \
                         WHERE account_id = ?1 AND remote_name = ?2",
                        params![f.account_id.0, f.remote_name],
                        |r| r.get(0),
                    )
                    .optional()?
            };
            let id = self.upsert_folder(f)?;
            if was_selectable == Some(true) {
                dropped.extend(super::pending_ops::take_ops_into(&tx, id, true)?);
            }
            ids.push(id);
        }
        for id in removed {
            dropped.extend(self.remove_folder(&tx, *id)?.unwrap_or_default());
        }
        // A move whose own folder went too has no messages left to show.
        dropped.retain(|op| !removed.contains(&op.folder_id));
        tx.commit()?;
        Ok((ids, dropped))
    }

    /// Returns the folder, or `None` if it doesn't exist.
    pub fn get_folder(&self, id: FolderId) -> Result<Option<Folder>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, account_id, remote_name, display_name, delimiter, role, uidvalidity, \
             uidnext, highestmodseq, is_subscribed, selectable, virtual_role FROM folders WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![id.0])?;
        rows.next()?.map(from_row).transpose()
    }

    /// Deletes every cached message of the folder (with their bodies and
    /// attachment metadata) and records the server's new `UIDVALIDITY` and
    /// `UIDNEXT`, in one transaction (RFC 9051 §2.3.1.1). The folder's
    /// queued actions go too: their UIDs now name other messages (#517).
    /// Returns whether the folder exists; if not, nothing is changed.
    pub fn reset_folder(
        &self,
        id: FolderId,
        uidvalidity: i64,
        uidnext: i64,
    ) -> Result<bool, StoreError> {
        Ok(self
            .reset_folder_reporting(id, uidvalidity, uidnext)?
            .is_some())
    }

    /// [`Store::reset_folder`], returning the queued actions it dropped so
    /// the user can be told (#517); `None` if the folder doesn't exist (then
    /// nothing is changed).
    pub fn reset_folder_reporting(
        &self,
        id: FolderId,
        uidvalidity: i64,
        uidnext: i64,
    ) -> Result<Option<Vec<crate::DroppedOp>>, StoreError> {
        let tx = self.write_tx()?;
        let Some(dropped) = reset_folder_in(&tx, id, Some(uidvalidity), Some(uidnext))? else {
            // Rolled back: no folder, nothing changed.
            return Ok(None);
        };
        tx.commit()?;
        Ok(Some(dropped))
    }

    /// Records the folder's `UIDNEXT` and `HIGHESTMODSEQ` after a sync.
    /// Call it only once the changes up to that `HIGHESTMODSEQ` are stored
    /// (RFC 7162 §3.1.2.1), so a failure never skips changes. Returns
    /// whether the folder exists.
    pub fn set_folder_sync_state(
        &self,
        id: FolderId,
        uidnext: i64,
        highestmodseq: Option<i64>,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE folders SET uidnext = ?2, highestmodseq = ?3 WHERE id = ?1",
            params![id.0, uidnext, highestmodseq],
        )?;
        Ok(n > 0)
    }

    /// Forgets the folder's stored `HIGHESTMODSEQ`, leaving `UIDNEXT`,
    /// `UIDVALIDITY` and everything else as they are, so the next sync
    /// compares flags instead of asking for the changes since it (#1510).
    /// Returns whether the folder exists.
    pub fn forget_folder_modseq(&self, id: FolderId) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE folders SET highestmodseq = NULL WHERE id = ?1",
            params![id.0],
        )?;
        Ok(n > 0)
    }

    /// Lists an account's folders ordered by remote name.
    pub fn list_folders(&self, account: AccountId) -> Result<Vec<Folder>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, account_id, remote_name, display_name, delimiter, role, uidvalidity, \
             uidnext, highestmodseq, is_subscribed, selectable, virtual_role FROM folders WHERE account_id = ?1 \
             ORDER BY remote_name",
        )?;
        let mut rows = stmt.query(params![account.0])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(from_row(r)?);
        }
        Ok(out)
    }

    /// Counts messages in the folder that are not `\Seen`, leaving out
    /// hidden ones and ones flagged `\Deleted` (#519), plus the unread
    /// messages a queued move is taking into it (#1448): they count here at
    /// once, not only once the folder syncs. So do the woken messages it lists
    /// until their move back, unread when the wake marks them so (#1840,
    /// `woken_rows`).
    pub fn count_unread(&self, folder: FolderId) -> Result<u64, StoreError> {
        let n: i64 = self.conn.query_row(
            &format!(
                "SELECT (SELECT count(*) FROM messages WHERE folder_id = ?1 AND seen = 0 \
                 AND hidden = 0 AND deleted = 0) + ({}) \
                 + (SELECT count(*) FROM ({}) x WHERE x.seen = 0)",
                unread_moving_into("o.dest_folder_id = ?1"),
                super::woken_rows("w.dest = ?1", false)
            ),
            params![folder.0],
            |r| r.get(0),
        )?;
        narrow(n, "count")
    }
}

/// [`Store::reset_folder_reporting`] inside `tx`: the folder's queued actions
/// and cached messages go, and `uidvalidity`/`uidnext` are recorded (`None`
/// for both: the folder counts as never synced, #1460). `None` if the folder
/// doesn't exist; the caller then rolls back.
pub(crate) fn reset_folder_in(
    tx: &rusqlite::Transaction<'_>,
    id: FolderId,
    uidvalidity: Option<i64>,
    uidnext: Option<i64>,
) -> Result<Option<Vec<crate::DroppedOp>>, StoreError> {
    let dropped = super::pending_ops::take_folder_ops(tx, id)?;
    // A refill may not load its message again (older than the newest), and it can't be told
    // from a delete: those colour hides go after the age limit only, and aren't taken over
    // by a copy in another folder (#1261). Hides orphaned before keep their stamp.
    tx.execute(
        "UPDATE local_colour_hidden SET reset_orphan = 1 WHERE folder_id = ?1 AND orphaned_at IS NULL",
        params![id.0],
    )?;
    tx.execute("DELETE FROM messages WHERE folder_id = ?1", params![id.0])?;
    // The owed UIDs (#3214) meant messages of the old numbering.
    tx.execute(
        "DELETE FROM headers_owed WHERE folder_id = ?1",
        params![id.0],
    )?;
    tx.execute(
        "UPDATE local_colour_hidden SET orphaned_at = CAST(strftime('%s', 'now') AS INTEGER) \
         WHERE folder_id = ?1 AND orphaned_at IS NULL",
        params![id.0],
    )?;
    let n = tx.execute(
        "UPDATE folders SET uidvalidity = ?2, uidnext = ?3, highestmodseq = NULL \
         WHERE id = ?1",
        params![id.0, uidvalidity, uidnext],
    )?;
    Ok((n > 0).then_some(dropped))
}
