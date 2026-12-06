use super::narrow;
use crate::{Account, AccountId, DroppedOp, FolderId, NewAccount, Security, Store, StoreError};

/// The folders a new incoming server reset (#1460), each with the queued
/// actions that went with it, to report as a `UIDVALIDITY` reset is.
pub type FolderResets = Vec<(FolderId, Vec<DroppedOp>)>;
use rusqlite::{params, Row};

const COLS: &str = "id, display_name, email, imap_host, imap_port, imap_security, \
                    smtp_host, smtp_port, smtp_security, username, created_at";

fn from_row(r: &Row<'_>) -> Result<Account, StoreError> {
    Ok(Account {
        id: AccountId(r.get(0)?),
        details: NewAccount {
            display_name: r.get(1)?,
            email: r.get(2)?,
            imap_host: r.get(3)?,
            imap_port: narrow(r.get(4)?, "imap_port")?,
            imap_security: Security::parse(&r.get::<_, String>(5)?, "imap_security")?,
            smtp_host: r.get(6)?,
            smtp_port: narrow(r.get(7)?, "smtp_port")?,
            smtp_security: Security::parse(&r.get::<_, String>(8)?, "smtp_security")?,
            username: r.get(9)?,
        },
        created_at: r.get(10)?,
    })
}

impl Store {
    /// Inserts an account and returns its id.
    pub fn insert_account(&self, a: &NewAccount) -> Result<AccountId, StoreError> {
        self.conn.execute(
            "INSERT INTO accounts (display_name, email, imap_host, imap_port, imap_security, \
             smtp_host, smtp_port, smtp_security, username) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                a.display_name,
                a.email,
                a.imap_host,
                a.imap_port,
                a.imap_security.as_str(),
                a.smtp_host,
                a.smtp_port,
                a.smtp_security.as_str(),
                a.username
            ],
        )?;
        Ok(AccountId(self.conn.last_insert_rowid()))
    }

    /// Returns the account, or `None` if it doesn't exist.
    pub fn get_account(&self, id: AccountId) -> Result<Option<Account>, StoreError> {
        let sql = format!("SELECT {COLS} FROM accounts WHERE id = ?1");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query(params![id.0])?;
        rows.next()?.map(from_row).transpose()
    }

    /// Lists all accounts, oldest first.
    pub fn list_accounts(&self) -> Result<Vec<Account>, StoreError> {
        let sql = format!("SELECT {COLS} FROM accounts ORDER BY id");
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(from_row(r)?);
        }
        Ok(out)
    }

    /// Inserts a local-only account (#289): it lives only on this device,
    /// and the core never syncs it or connects anywhere for it.
    pub fn insert_local_account(&self, a: &NewAccount) -> Result<AccountId, StoreError> {
        let tx = self.write_tx()?;
        let id = self.insert_account(a)?;
        tx.execute(
            "UPDATE accounts SET local_only = 1 WHERE id = ?1",
            params![id.0],
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// Whether the account is local-only. `false` for an account that
    /// doesn't exist.
    pub fn is_local_account(&self, id: AccountId) -> Result<bool, StoreError> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT local_only FROM accounts WHERE id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                e => Err(e),
            })?;
        Ok(found == Some(1))
    }

    /// The local-only account with this address, if there is one.
    pub fn find_local_account(&self, email: &str) -> Result<Option<AccountId>, StoreError> {
        self.conn
            .query_row(
                "SELECT id FROM accounts WHERE local_only = 1 AND email = ?1 ORDER BY id LIMIT 1",
                params![email],
                |r| r.get(0),
            )
            .map(|id| Some(AccountId(id)))
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                e => Err(e.into()),
            })
    }

    /// Moves an account to new servers (#1460): `new`'s IMAP and SMTP host,
    /// port and security replace the stored ones, and nothing else of `new`
    /// is read. Only if the row still holds `expected`'s servers and
    /// username (the values a check started from): otherwise, or if the
    /// account is gone, local-only, JMAP or OAuth, nothing changes and this returns
    /// `None`. Saved, it returns each reset folder with the queued actions
    /// that went with it, to report as a `UIDVALIDITY` reset is (empty
    /// without `new_incoming_server`).
    ///
    /// With `new_incoming_server`, the same transaction treats the account
    /// as a new mailbox. Every folder is reset as for a `UIDVALIDITY` change,
    /// with no numbering recorded, so its cached messages and queued actions
    /// go and the next sync downloads again (UIDs only mean something on one
    /// server, RFC 9051 §2.3.1.1). Every other UID kept for the old server
    /// goes too, so none is ever used on the new one: a draft's uploaded
    /// copy (the draft is uploaded again), the Outbox's draft copy, and a
    /// snooze's half-done copy (the snooze starts again from the beginning).
    /// The new-mail baseline and the messages remembered by UID are
    /// forgotten, so the first sync notifies nothing; the server rules state goes, so Sieve is probed on the new
    /// server; and the trusted authentication server name goes, as the new
    /// provider doesn't remove headers that carry the old one's.
    pub fn update_account_servers(
        &self,
        id: AccountId,
        expected: &NewAccount,
        new: &NewAccount,
        new_incoming_server: bool,
    ) -> Result<Option<FolderResets>, StoreError> {
        let tx = self.write_tx()?;
        let n = tx.execute(
            "UPDATE accounts SET imap_host = ?9, imap_port = ?10, imap_security = ?11, \
             smtp_host = ?12, smtp_port = ?13, smtp_security = ?14 \
             WHERE id = ?1 AND local_only = 0 AND protocol = 'imap' \
             AND oauth_provider IS NULL AND imap_host = ?2 AND imap_port = ?3 \
             AND imap_security = ?4 AND smtp_host = ?5 AND smtp_port = ?6 \
             AND smtp_security = ?7 AND username = ?8",
            params![
                id.0,
                expected.imap_host,
                expected.imap_port,
                expected.imap_security.as_str(),
                expected.smtp_host,
                expected.smtp_port,
                expected.smtp_security.as_str(),
                expected.username,
                new.imap_host,
                new.imap_port,
                new.imap_security.as_str(),
                new.smtp_host,
                new.smtp_port,
                new.smtp_security.as_str(),
            ],
        )?;
        if n == 0 {
            // Rolled back on drop: nothing changed.
            return Ok(None);
        }
        let mut resets = Vec::new();
        if new_incoming_server {
            let folders: Vec<i64> = {
                let mut stmt = tx.prepare("SELECT id FROM folders WHERE account_id = ?1")?;
                let rows = stmt.query_map(params![id.0], |r| r.get(0))?;
                rows.collect::<Result<_, _>>()?
            };
            for folder in folders {
                let folder = FolderId(folder);
                if let Some(dropped) = super::folders::reset_folder_in(&tx, folder, None, None)? {
                    resets.push((folder, dropped));
                }
            }
            tx.execute(
                "UPDATE drafts SET server_folder_id = NULL, server_uid = NULL, dirty = 1, \
                 attempts = 0, next_attempt_at = 0 WHERE account_id = ?1",
                params![id.0],
            )?;
            for table in ["outbox", "outbox_deleted"] {
                tx.execute(
                    &format!(
                        "UPDATE {table} SET draft_server_folder_id = NULL, \
                         draft_server_uid = NULL WHERE account_id = ?1"
                    ),
                    params![id.0],
                )?;
            }
            tx.execute(
                "UPDATE snoozes SET step = 0, target_uidnext = NULL, copy_uid = NULL, \
                 rollback_since = NULL WHERE account_id = ?1",
                params![id.0],
            )?;
            tx.execute(
                "UPDATE accounts SET provider_authserv_id = NULL WHERE id = ?1",
                params![id.0],
            )?;
            tx.execute(
                "DELETE FROM notify_accounts WHERE account_id = ?1",
                params![id.0],
            )?;
            // A message without a Message-ID is remembered by its folder and
            // UID (`uid:<folder>:<uid>`): the folders keep their ids, so the
            // new server's message under an old UID would never be notified.
            tx.execute(
                // Case-sensitive: `LIKE` would match a Message-ID `UID:…`.
                "DELETE FROM notified WHERE account_id = ?1 AND substr(key, 1, 4) = 'uid:'",
                params![id.0],
            )?;
            tx.execute(
                "DELETE FROM server_rules_deployed WHERE account_id = ?1",
                params![id.0],
            )?;
            tx.execute(
                "DELETE FROM server_rules WHERE account_id = ?1",
                params![id.0],
            )?;
        }
        tx.commit()?;
        Ok(Some(resets))
    }

    /// Deletes an account and, by cascade, everything under it. Returns
    /// whether an account was deleted.
    pub fn delete_account(&self, id: AccountId) -> Result<bool, StoreError> {
        let n = self
            .conn
            .execute("DELETE FROM accounts WHERE id = ?1", params![id.0])?;
        Ok(n > 0)
    }

    /// Changes the account's sender name (#1284), as given: the core checks
    /// and trims it first. Returns whether the account exists.
    pub fn set_account_display_name(&self, id: AccountId, name: &str) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE accounts SET display_name = ?1 WHERE id = ?2",
            params![name, id.0],
        )?;
        Ok(n > 0)
    }
}
