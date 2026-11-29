//! Senders whose remote images load without asking (#555, ADR 0012). See
//! `migrations/0036_trusted_image_senders.sql`. Values arrive normalised by
//! mailcrane-core; the store keeps and compares them as they are.

use crate::{AccountId, Store, StoreError};
use rusqlite::params;

/// What a trusted entry names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustKind {
    /// One address, such as `ana@example.net`.
    Address,
    /// Every address at one exact domain, such as `example.net` (not its subdomains).
    Domain,
}

impl TrustKind {
    /// The name stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Domain => "domain",
        }
    }

    fn parse(s: &str) -> Result<Self, StoreError> {
        match s {
            "address" => Ok(Self::Address),
            "domain" => Ok(Self::Domain),
            _ => Err(StoreError::Corrupt {
                column: "trusted_image_senders.kind",
            }),
        }
    }
}

/// One trusted entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedImageSender {
    pub kind: TrustKind,
    pub value: String,
    /// Unix seconds.
    pub created_at: i64,
}

impl Store {
    /// Trusts `value` for `account`. Trusting it again changes nothing.
    pub fn trust_image_sender(
        &self,
        account: AccountId,
        kind: TrustKind,
        value: &str,
        now: i64,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT OR IGNORE INTO trusted_image_senders (account_id, kind, value, created_at) \
             VALUES (?1, ?2, ?3, ?4)",
            params![account.0, kind.as_str(), value, now],
        )?;
        Ok(())
    }

    /// Stops trusting `value`. Returns whether it was trusted.
    pub fn untrust_image_sender(
        &self,
        account: AccountId,
        kind: TrustKind,
        value: &str,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "DELETE FROM trusted_image_senders WHERE account_id = ?1 AND kind = ?2 AND value = ?3",
            params![account.0, kind.as_str(), value],
        )?;
        Ok(n > 0)
    }

    /// The account's trusted entries, oldest first.
    pub fn trusted_image_senders(
        &self,
        account: AccountId,
    ) -> Result<Vec<TrustedImageSender>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, value, created_at FROM trusted_image_senders WHERE account_id = ?1 \
             ORDER BY created_at, kind, value",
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
            let (kind, value, created_at) = row?;
            out.push(TrustedImageSender {
                kind: TrustKind::parse(&kind)?,
                value,
                created_at,
            });
        }
        Ok(out)
    }

    /// Whether `address` or `domain` (both normalised) is trusted for `account`.
    pub fn image_sender_trusted(
        &self,
        account: AccountId,
        address: &str,
        domain: &str,
    ) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM trusted_image_senders WHERE account_id = ?1 \
             AND ((kind = 'address' AND value = ?2) OR (kind = 'domain' AND value = ?3)))",
            params![account.0, address, domain],
            |r| r.get(0),
        )?)
    }
}
