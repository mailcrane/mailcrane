//! Accounts a server signed out (#766, migration 0029): per scope, so
//! receiving can work while sending is refused.

use crate::error::StoreError;
use crate::{AccountId, Store};
use rusqlite::params;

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
    pub fn clear_sign_in_needed(&self, account: AccountId) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM sign_in_needed WHERE account_id = ?1",
            params![account.0],
        )?;
        self.conn.execute(
            "UPDATE outbox SET next_attempt_at = 0
             WHERE account_id = ?1 AND state = 'queued' AND last_error = 'sign_in_again'",
            params![account.0],
        )?;
        Ok(())
    }
}
