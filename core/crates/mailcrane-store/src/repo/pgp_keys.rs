//! OpenPGP keys (#525): public material in the clear, a key of ours with its private part wrapped by
//! `mailcrane_core::secret_at_rest`. See `migrations/0030_pgp_keys.sql` and ADR 0010.
//!
//! This repository never sees an unwrapped private key: it stores and returns the ciphertext, the
//! nonce and the policy code as they are.

use std::fmt;

use crate::{AccountId, Store, StoreError};
use rusqlite::{params, OptionalExtension, Row};

/// A private key as wrapped by the platform key (ciphertext only).
#[derive(Clone, PartialEq, Eq)]
pub struct WrappedPrivate {
    /// AES-256-GCM ciphertext and tag.
    pub ciphertext: Vec<u8>,
    /// The AEAD nonce.
    pub nonce: Vec<u8>,
    /// `WrapPolicy::code()`: 0 plain, 1 screen lock.
    pub policy: i64,
}

impl fmt::Debug for WrappedPrivate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WrappedPrivate")
            .field("ciphertext_len", &self.ciphertext.len())
            .field("nonce_len", &self.nonce.len())
            .field("policy", &self.policy)
            .finish()
    }
}

/// One stored OpenPGP key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PgpKeyRow {
    /// The fingerprint, upper-case hex (40 characters for v4, 64 for v6).
    pub fingerprint: String,
    /// 4 or 6.
    pub key_version: u8,
    /// The transferable public key, binary (not armored).
    pub public_key: Vec<u8>,
    /// A display copy of the primary user id (`KeyInfo::primary_user_id`), converted to UTF-8
    /// lossily: old keys may hold other bytes. The key's own bytes in `public_key` stay exact.
    pub primary_user_id: Option<String>,
    /// The key's creation time, unix seconds.
    pub created_at: i64,
    /// When this install added it, unix seconds.
    pub added_at: i64,
    /// The account it was made or imported for; `None` once that account is removed.
    pub account: Option<AccountId>,
    /// Our private key, wrapped; `None` for a correspondent's key.
    pub wrapped: Option<WrappedPrivate>,
}

const COLUMNS: &str =
    "fingerprint, key_version, public_key, primary_user_id, created_at, added_at, \
                       account_id, wrapped_private, wrap_nonce, wrap_policy";

fn row(r: &Row<'_>) -> rusqlite::Result<PgpKeyRow> {
    let ciphertext: Option<Vec<u8>> = r.get(7)?;
    let nonce: Option<Vec<u8>> = r.get(8)?;
    let policy: Option<i64> = r.get(9)?;
    let wrapped = match (ciphertext, nonce, policy) {
        (Some(ciphertext), Some(nonce), Some(policy)) => Some(WrappedPrivate {
            ciphertext,
            nonce,
            policy,
        }),
        _ => None,
    };
    Ok(PgpKeyRow {
        fingerprint: r.get(0)?,
        key_version: r.get(1)?,
        public_key: r.get(2)?,
        primary_user_id: r.get(3)?,
        created_at: r.get(4)?,
        added_at: r.get(5)?,
        account: r.get::<_, Option<i64>>(6)?.map(AccountId),
        wrapped,
    })
}

impl Store {
    /// Adds a key, or updates the public part of one already stored (a refreshed copy: new user ids
    /// or subkeys). For a key already stored, `row.public_key` must be the stored copy merged with
    /// the new one (`mailcrane_pgp::merge_public`), never the new copy alone: a stale or stripped
    /// copy would erase a revocation or a renewed expiry (#824 review). An update keeps the account the key
    /// already has (its first owner, whose screen-lock setting covers it, #2030 review), takes
    /// `row.account` only when it has none (pass `None` not to give it one: a caller adopting a key
    /// that still holds a secret must first wrap that secret for the new account), and keeps any
    /// wrapped private part: `row.wrapped` is ignored here, set it with
    /// [`Store::set_pgp_wrapped_private`].
    pub fn upsert_pgp_public_key(&self, row: &PgpKeyRow) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO pgp_keys (fingerprint, key_version, public_key, primary_user_id, created_at, \
             added_at, account_id) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
             ON CONFLICT (fingerprint) DO UPDATE SET public_key = excluded.public_key, \
             primary_user_id = excluded.primary_user_id, created_at = excluded.created_at, \
             account_id = COALESCE(pgp_keys.account_id, excluded.account_id)",
            params![
                row.fingerprint,
                row.key_version,
                row.public_key,
                row.primary_user_id,
                row.created_at,
                row.added_at,
                row.account.map(|a| a.0),
            ],
        )?;
        Ok(())
    }

    /// Gives a stored key to `account`. Returns false if there's no such key. Only for a key whose
    /// secret part is being stored for that account in the same transaction (#2030 review): the
    /// upsert otherwise keeps a key's first account.
    pub fn set_pgp_key_account(
        &self,
        fingerprint: &str,
        account: AccountId,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE pgp_keys SET account_id = ?2 WHERE fingerprint = ?1",
            params![fingerprint, account.0],
        )?;
        Ok(n > 0)
    }

    /// Stores the wrapped private part of a key already stored. Returns false if there's no such key.
    pub fn set_pgp_wrapped_private(
        &self,
        fingerprint: &str,
        wrapped: &WrappedPrivate,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE pgp_keys SET wrapped_private = ?2, wrap_nonce = ?3, wrap_policy = ?4 \
             WHERE fingerprint = ?1",
            params![
                fingerprint,
                wrapped.ciphertext,
                wrapped.nonce,
                wrapped.policy
            ],
        )?;
        Ok(n > 0)
    }

    /// Drops a key's private part and keeps its public part. Returns false if there was none.
    pub fn clear_pgp_wrapped_private(&self, fingerprint: &str) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE pgp_keys SET wrapped_private = NULL, wrap_nonce = NULL, wrap_policy = NULL \
             WHERE fingerprint = ?1 AND wrapped_private IS NOT NULL",
            params![fingerprint],
        )?;
        Ok(n > 0)
    }

    /// One key by fingerprint.
    pub fn pgp_key(&self, fingerprint: &str) -> Result<Option<PgpKeyRow>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM pgp_keys WHERE fingerprint = ?1"),
                params![fingerprint],
                row,
            )
            .optional()?)
    }

    /// Every stored key, by fingerprint.
    pub fn pgp_keys(&self) -> Result<Vec<PgpKeyRow>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM pgp_keys ORDER BY fingerprint"
        ))?;
        let rows = stmt.query_map([], row)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Deletes a key, public and private. Returns false if there was none.
    pub fn delete_pgp_key(&self, fingerprint: &str) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "DELETE FROM pgp_keys WHERE fingerprint = ?1",
            params![fingerprint],
        )?;
        Ok(n > 0)
    }

    /// Whether any private key is wrapped under the policy with this code. When the policy's platform
    /// key is missing, this says whether a new one may be made (no) or the old one is lost (yes).
    pub fn pgp_wrapped_under(&self, policy: i64) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pgp_keys WHERE wrap_policy = ?1)",
            params![policy],
            |r| r.get(0),
        )?)
    }

    /// Every key of `account` with a wrapped private part, by fingerprint. Keys whose account was
    /// removed (`account_id` NULL) and other accounts' keys are not listed.
    pub fn pgp_wrapped_keys_of(&self, account: AccountId) -> Result<Vec<PgpKeyRow>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM pgp_keys WHERE account_id = ?1 AND wrapped_private IS NOT NULL \
             ORDER BY fingerprint"
        ))?;
        let rows = stmt
            .query_map(params![account.0], row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Whether the account's secret keys are wrapped under the platform key that needs the screen
    /// lock (#2030); `None` when the account doesn't exist.
    pub fn pgp_require_screen_lock(&self, account: AccountId) -> Result<Option<bool>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT pgp_require_screen_lock FROM accounts WHERE id = ?1",
                params![account.0],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(|v| v != 0))
    }

    /// Saves the account's screen-lock setting. Returns whether the account exists. It opens no
    /// transaction of its own, so it can run inside [`Store::in_transaction`] with the re-wrapped
    /// keys' [`Store::set_pgp_wrapped_private`].
    pub fn set_pgp_require_screen_lock(
        &self,
        account: AccountId,
        require: bool,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "UPDATE accounts SET pgp_require_screen_lock = ?2 WHERE id = ?1",
            params![account.0, require],
        )?;
        Ok(n > 0)
    }
}
