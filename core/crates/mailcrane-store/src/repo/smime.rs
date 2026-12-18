//! S/MIME certificates (#665, ADR 0015): public data only. See `migrations/0067_smime_certs.sql`.
//!
//! An S/MIME private key lives in the platform keystore, never here. This repository stores what
//! `mailcrane_smime::parse_certificate` read from a certificate, per account, and finds the
//! certificates that claim an address.

use rusqlite::{params, OptionalExtension, Row};

use crate::{AccountId, Store, StoreError};

/// The most `peer` certificates one account keeps; adding one more evicts the oldest
/// (`added_at`), so a stream of signed mail can't grow the table without bound.
pub const MAX_SMIME_PEER_CERTS: usize = 500;

/// The most addresses kept for one certificate (the first ones it lists).
pub const MAX_SMIME_CERT_ADDRESSES: usize = 64;

/// The largest certificate stored, in bytes (`mailcrane_smime::MAX_CERT_BYTES`).
pub const MAX_SMIME_CERT_DER_BYTES: usize = 64 * 1024;

/// The largest SMIMECapabilities attribute stored, in bytes.
pub const MAX_SMIME_CAPABILITIES_BYTES: usize = 4096;

/// Whose certificate a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmimeCertSource {
    /// The account's own: its private key is in the platform keystore.
    Own,
    /// A correspondent's.
    Peer,
}

impl SmimeCertSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::Peer => "peer",
        }
    }
}

/// One stored certificate, as one account knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmimeCertRow {
    /// The account it belongs to.
    pub account: AccountId,
    /// SHA-256 of `der`, upper-case hex (64 characters).
    pub fingerprint: String,
    /// Own or a correspondent's.
    pub source: SmimeCertSource,
    /// The certificate, DER.
    pub der: Vec<u8>,
    /// The subject, RFC 4514 form. Data from outside (AGENTS.md §4).
    pub subject: String,
    /// notBefore, unix seconds.
    pub not_before: i64,
    /// notAfter, unix seconds.
    pub not_after: i64,
    /// Whether its key may sign S/MIME (keyUsage and extendedKeyUsage).
    pub can_sign: bool,
    /// Whether mail may be encrypted to it.
    pub can_encrypt: bool,
    /// The raw SMIMECapabilities attribute (RFC 8551 §2.5.2) a signature carried, if any.
    pub capabilities: Option<Vec<u8>>,
    /// When this install added it (or, for a peer, last saw it again), unix seconds.
    pub added_at: i64,
    /// The addresses it claims, lower-cased (ASCII: S/MIME addresses here are ASCII only).
    pub addresses: Vec<String>,
}

const COLUMNS: &str = "account_id, fingerprint, source, der, subject, not_before, not_after, \
                       can_sign, can_encrypt, capabilities, added_at";

fn row(r: &Row<'_>) -> rusqlite::Result<SmimeCertRow> {
    let source: String = r.get(2)?;
    let source = match source.as_str() {
        "own" => SmimeCertSource::Own,
        "peer" => SmimeCertSource::Peer,
        _ => {
            return Err(rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                "unknown smime_certs.source".into(),
            ))
        }
    };
    Ok(SmimeCertRow {
        account: AccountId(r.get(0)?),
        fingerprint: r.get(1)?,
        source,
        der: r.get(3)?,
        subject: r.get(4)?,
        not_before: r.get(5)?,
        not_after: r.get(6)?,
        can_sign: r.get(7)?,
        can_encrypt: r.get(8)?,
        capabilities: r.get(9)?,
        added_at: r.get(10)?,
        addresses: Vec::new(),
    })
}

fn is_fingerprint(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F'))
}

/// The addresses to store: lower-cased, de-duplicated, within the column's length check, at most
/// [`MAX_SMIME_CERT_ADDRESSES`], in the certificate's order.
fn addresses_to_store(addresses: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in addresses {
        let a = a.to_ascii_lowercase();
        if !(3..=254).contains(&a.len()) || out.contains(&a) {
            continue;
        }
        out.push(a);
        if out.len() == MAX_SMIME_CERT_ADDRESSES {
            break;
        }
    }
    out
}

impl Store {
    /// Adds a certificate to its account, or, when the account already has it (same fingerprint),
    /// updates it in place: one row per account and certificate. An `own` row never turns back into
    /// a `peer` one (a correspondent's copy of our certificate doesn't demote it), while a `peer`
    /// row becomes `own` when its key is imported. `capabilities` replaces the stored attribute only
    /// when given, and `added_at` only moves forward. `row.addresses` are stored lower-cased.
    ///
    /// Adding a `peer` row evicts the account's oldest peer rows past [`MAX_SMIME_PEER_CERTS`],
    /// never the row just added. All in one transaction.
    pub fn add_smime_cert(&self, row: &SmimeCertRow) -> Result<(), StoreError> {
        if !is_fingerprint(&row.fingerprint) {
            return Err(StoreError::Invalid {
                field: "fingerprint",
            });
        }
        if row.der.is_empty() || row.der.len() > MAX_SMIME_CERT_DER_BYTES {
            return Err(StoreError::Invalid { field: "der" });
        }
        if row
            .capabilities
            .as_ref()
            .is_some_and(|c| c.is_empty() || c.len() > MAX_SMIME_CAPABILITIES_BYTES)
        {
            return Err(StoreError::Invalid {
                field: "capabilities",
            });
        }
        let addresses = addresses_to_store(&row.addresses);
        let tx = self.write_tx()?;
        tx.execute(
            "INSERT INTO smime_certs (account_id, fingerprint, source, der, subject, not_before, \
             not_after, can_sign, can_encrypt, capabilities, added_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
             ON CONFLICT (account_id, fingerprint) DO UPDATE SET \
             source = CASE WHEN smime_certs.source = 'own' OR excluded.source = 'own' \
                      THEN 'own' ELSE 'peer' END, \
             capabilities = COALESCE(excluded.capabilities, smime_certs.capabilities), \
             added_at = max(smime_certs.added_at, excluded.added_at)",
            params![
                row.account.0,
                row.fingerprint,
                row.source.as_str(),
                row.der,
                row.subject,
                row.not_before,
                row.not_after,
                row.can_sign,
                row.can_encrypt,
                row.capabilities,
                row.added_at,
            ],
        )?;
        {
            let mut insert = tx.prepare(
                "INSERT OR IGNORE INTO smime_cert_addresses (account_id, fingerprint, address) \
                 VALUES (?1, ?2, ?3)",
            )?;
            for address in &addresses {
                insert.execute(params![row.account.0, row.fingerprint, address])?;
            }
        }
        if row.source == SmimeCertSource::Peer {
            let keep = i64::try_from(MAX_SMIME_PEER_CERTS)
                .map_err(|_| StoreError::Invalid { field: "keep" })?;
            // The row just added sorts first, so it is never the one evicted, even when its
            // added_at is older than the rest (a clock that went back).
            tx.execute(
                "DELETE FROM smime_certs WHERE account_id = ?1 AND source = 'peer' \
                 AND fingerprint IN (SELECT fingerprint FROM smime_certs \
                   WHERE account_id = ?1 AND source = 'peer' \
                   ORDER BY (fingerprint = ?2) DESC, added_at DESC, fingerprint DESC \
                   LIMIT -1 OFFSET ?3)",
                params![row.account.0, row.fingerprint, keep],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// One of the account's certificates by fingerprint.
    pub fn smime_cert(
        &self,
        account: AccountId,
        fingerprint: &str,
    ) -> Result<Option<SmimeCertRow>, StoreError> {
        let found = self
            .conn
            .query_row(
                &format!(
                    "SELECT {COLUMNS} FROM smime_certs WHERE account_id = ?1 AND fingerprint = ?2"
                ),
                params![account.0, fingerprint],
                row,
            )
            .optional()?;
        found.map(|r| self.with_addresses(r)).transpose()
    }

    /// The account's certificates: its own first, then peers, each newest `not_before` first.
    pub fn smime_certs(&self, account: AccountId) -> Result<Vec<SmimeCertRow>, StoreError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM smime_certs WHERE account_id = ?1 \
                 ORDER BY source = 'peer', not_before DESC, fingerprint"
        ))?;
        let rows = stmt
            .query_map(params![account.0], row)?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().map(|r| self.with_addresses(r)).collect()
    }

    /// The account's certificates (own and peer) that claim `address`, compared without regard to
    /// ASCII case: those valid at `now` first, newest `not_before` first; then the ones expired or
    /// not yet valid at `now`, in the same order.
    pub fn smime_certs_for_address(
        &self,
        account: AccountId,
        address: &str,
        now: i64,
    ) -> Result<Vec<SmimeCertRow>, StoreError> {
        let address = address.to_ascii_lowercase();
        let mut stmt = self.conn.prepare(
            "SELECT c.account_id, c.fingerprint, c.source, c.der, c.subject, c.not_before, \
                 c.not_after, c.can_sign, c.can_encrypt, c.capabilities, c.added_at \
                 FROM smime_cert_addresses a JOIN smime_certs c \
                   ON c.account_id = a.account_id AND c.fingerprint = a.fingerprint \
                 WHERE a.account_id = ?1 AND a.address = ?2 \
                 ORDER BY (c.not_after < ?3 OR c.not_before > ?3), c.not_before DESC, c.fingerprint",
        )?;
        let rows = stmt
            .query_map(params![account.0, address, now], row)?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().map(|r| self.with_addresses(r)).collect()
    }

    /// Deletes one of the account's certificates and its addresses. Returns false if there was
    /// none.
    pub fn delete_smime_cert(
        &self,
        account: AccountId,
        fingerprint: &str,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "DELETE FROM smime_certs WHERE account_id = ?1 AND fingerprint = ?2",
            params![account.0, fingerprint],
        )?;
        Ok(n > 0)
    }

    fn with_addresses(&self, mut r: SmimeCertRow) -> Result<SmimeCertRow, StoreError> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT address FROM smime_cert_addresses WHERE account_id = ?1 AND fingerprint = ?2 \
             ORDER BY address",
        )?;
        r.addresses = stmt
            .query_map(params![r.account.0, r.fingerprint], |x| x.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_lower_cased_deduplicated_and_capped() {
        let many: Vec<String> = (0..100).map(|i| format!("U{i}@Example.org")).collect();
        let got = addresses_to_store(&many);
        assert_eq!(got.len(), MAX_SMIME_CERT_ADDRESSES);
        assert_eq!(got.first().map(String::as_str), Some("u0@example.org"));
        let dup = addresses_to_store(&["A@EXAMPLE.ORG".into(), "a@example.org".into()]);
        assert_eq!(dup, ["a@example.org"]);
    }

    #[test]
    fn fingerprints_are_upper_hex_of_64() {
        assert!(is_fingerprint(&"A".repeat(64)));
        assert!(!is_fingerprint(&"a".repeat(64)));
        assert!(!is_fingerprint(&"A".repeat(40)));
    }
}
