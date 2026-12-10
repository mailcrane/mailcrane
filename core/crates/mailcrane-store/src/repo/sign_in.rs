//! Accounts a server signed out (#766, migration 0029): per scope, so
//! receiving can work while sending is refused.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::error::StoreError;
use crate::{AccountId, Store};
use rusqlite::params;

/// Which sign-in of an account a credential was read under (#1820): taken
/// with [`Store::sign_in_epoch`] before the credential is read, and handed
/// to [`Store::set_sign_in_needed_since`] when the server rejects it, so a
/// rejection of a credential the user has since replaced isn't recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignInEpoch(u64);

/// One account's sign-ins in this process (#1820): how many times it signed
/// in again, and a lock that makes checking that count and recording a
/// sign-out one step against [`Store::clear_sign_in_needed`]. Per account,
/// so a write waiting on the database holds up no other account, and the
/// count is read without the lock.
#[derive(Default)]
struct Gate {
    lock: Mutex<()>,
    sign_ins: AtomicU64,
}

impl Gate {
    fn hold(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// The [`Gate`] of `account` in the database `scope` (`Store::cache_scope`).
/// Sign-ins in another process aren't seen; the app has one.
fn gate(scope: &str, account: AccountId) -> Arc<Gate> {
    type Gates = Mutex<HashMap<(String, i64), Arc<Gate>>>;
    static GATES: OnceLock<Gates> = OnceLock::new();
    let mut gates = GATES
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    gates
        .entry((scope.to_owned(), account.0))
        .or_default()
        .clone()
}

/// What a sign-in is needed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignInScope {
    /// Sync and live updates (IMAP, JMAP).
    Receiving,
    /// Sending and the outbox (SMTP, JMAP submission).
    Sending,
    /// Server-side rules (ManageSieve).
    Rules,
}

impl SignInScope {
    fn as_str(self) -> &'static str {
        match self {
            SignInScope::Receiving => "receiving",
            SignInScope::Sending => "sending",
            SignInScope::Rules => "rules",
        }
    }

    fn parse(s: &str) -> Result<Self, StoreError> {
        match s {
            "receiving" => Ok(SignInScope::Receiving),
            "sending" => Ok(SignInScope::Sending),
            "rules" => Ok(SignInScope::Rules),
            _ => Err(StoreError::Corrupt {
                column: "sign_in_needed.scope",
            }),
        }
    }
}

/// How the account signs in, which decides what "sign in again" opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SignInMethod {
    /// A password: "Update password".
    Password,
    /// An OAuth provider: its sign-in page.
    OAuth,
}

impl SignInMethod {
    fn as_str(self) -> &'static str {
        match self {
            SignInMethod::Password => "password",
            SignInMethod::OAuth => "oauth",
        }
    }

    fn parse(s: &str) -> Result<Self, StoreError> {
        match s {
            "password" => Ok(SignInMethod::Password),
            "oauth" => Ok(SignInMethod::OAuth),
            _ => Err(StoreError::Corrupt {
                column: "sign_in_needed.method",
            }),
        }
    }
}

/// One scope of an account that needs signing in again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignInNeeded {
    pub scope: SignInScope,
    pub method: SignInMethod,
    /// Unix seconds of the first rejection.
    pub since: i64,
}

impl Store {
    /// Records that the server rejected `account`'s credentials for `scope`.
    /// The first rejection's time is kept. Returns whether the account
    /// exists.
    pub fn set_sign_in_needed(
        &self,
        account: AccountId,
        scope: SignInScope,
        method: SignInMethod,
        now: i64,
    ) -> Result<bool, StoreError> {
        if self.get_account(account)?.is_none() {
            return Ok(false);
        }
        self.conn.execute(
            "INSERT INTO sign_in_needed (account_id, scope, method, since) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (account_id, scope) DO UPDATE SET method = excluded.method",
            params![account.0, scope.as_str(), method.as_str(), now],
        )?;
        Ok(true)
    }

    /// The sign-in a credential of `account` read from now on belongs to
    /// (#1820): take it before reading the credential.
    pub fn sign_in_epoch(&self, account: AccountId) -> SignInEpoch {
        let gate = gate(self.cache_scope(), account);
        SignInEpoch(gate.sign_ins.load(Ordering::SeqCst))
    }

    /// [`Store::set_sign_in_needed`] for a credential read under `epoch`:
    /// nothing is recorded if the account signed in again since (#1820),
    /// because the rejection was of the credential it replaced. Returns
    /// whether it was recorded.
    pub fn set_sign_in_needed_since(
        &self,
        account: AccountId,
        scope: SignInScope,
        method: SignInMethod,
        now: i64,
        epoch: SignInEpoch,
    ) -> Result<bool, StoreError> {
        let gate = gate(self.cache_scope(), account);
        // Held while recording, so a sign-in can't clear between the check
        // and the write.
        let _held = gate.hold();
        if gate.sign_ins.load(Ordering::SeqCst) != epoch.0 {
            return Ok(false);
        }
        self.set_sign_in_needed(account, scope, method, now)
    }

    /// The scopes `account` needs signing in again for, receiving first.
    pub fn sign_in_needed(&self, account: AccountId) -> Result<Vec<SignInNeeded>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT scope, method, since FROM sign_in_needed WHERE account_id = ?1
             ORDER BY CASE scope WHEN 'receiving' THEN 0 WHEN 'sending' THEN 1 ELSE 2 END",
        )?;
        let rows = stmt.query_map(params![account.0], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (scope, method, since) = row?;
            out.push(SignInNeeded {
                scope: SignInScope::parse(&scope)?,
                method: SignInMethod::parse(&method)?,
                since,
            });
        }
        Ok(out)
    }

    /// Whether `account` needs signing in again for `scope`: while it does,
    /// nothing tries that login (#766).
    pub fn needs_sign_in_for(
        &self,
        account: AccountId,
        scope: SignInScope,
    ) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sign_in_needed WHERE account_id = ?1 AND scope = ?2)",
            params![account.0, scope.as_str()],
            |r| r.get::<_, bool>(0),
        )?)
    }

    /// The account signed in again: every scope works again, and mail that
    /// waited for it is due at once (#867 review).
    /// A rejection of a credential read before this is no longer recorded
    /// ([`Store::set_sign_in_needed_since`], #1820).
    pub fn clear_sign_in_needed(&self, account: AccountId) -> Result<(), StoreError> {
        self.clear_sign_ins(account, true)
    }

    /// [`Store::clear_sign_in_needed`] that isn't a sign-in: for putting
    /// back the sign-outs a failed change replaced, with the credential
    /// unchanged. A rejection of that credential still in flight is then
    /// recorded, so it isn't sent again (#766, #1872 review).
    pub fn clear_sign_in_needed_unchanged(&self, account: AccountId) -> Result<(), StoreError> {
        self.clear_sign_ins(account, false)
    }

    /// Deletes `account`'s sign-outs, counting a sign-in when `signed_in`.
    fn clear_sign_ins(&self, account: AccountId, signed_in: bool) -> Result<(), StoreError> {
        {
            let gate = gate(self.cache_scope(), account);
            let _held = gate.hold();
            self.conn.execute(
                "DELETE FROM sign_in_needed WHERE account_id = ?1",
                params![account.0],
            )?;
            if signed_in {
                gate.sign_ins.fetch_add(1, Ordering::SeqCst);
            }
        }
        self.conn.execute(
            "UPDATE outbox SET next_attempt_at = 0
             WHERE account_id = ?1 AND state = 'queued' AND last_error = 'sign_in_again'",
            params![account.0],
        )?;
        Ok(())
    }
}
