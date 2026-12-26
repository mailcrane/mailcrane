//! Blocked senders (#3017). See `migrations/0083_blocked_senders.sql`.
//! Values arrive normalised by mailcrane-core (lower-case, IDN domains as
//! A-labels); the store keeps and compares them as they are.

use crate::{AccountId, Store, StoreError};
use rusqlite::{params, OptionalExtension};

/// Most entries one account's block list holds.
pub const MAX_BLOCKED_SENDERS: usize = 2_000;

/// What a block entry names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockKind {
    /// One exact address, such as `ann@example.org`.
    Address,
    /// A domain and all its subdomains, such as `example.org`.
    Domain,
}

impl BlockKind {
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
                column: "blocked_senders.kind",
            }),
        }
    }
}

/// One block entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BlockedSender {
    pub kind: BlockKind,
    pub value: String,
    /// Unix seconds.
    pub created_at: i64,
}

/// What [`Store::block_sender`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockInsert {
    /// The entry is new.
    Added,
    /// The entry was already there; nothing changed.
    AlreadyThere,
    /// The account already has [`MAX_BLOCKED_SENDERS`] entries; nothing changed.
    Full,
}

impl Store {
    /// Blocks `value` for `account`. Blocking it again changes nothing, and
    /// neither does a new entry on a full list.
    pub fn block_sender(
        &self,
        account: AccountId,
        kind: BlockKind,
        value: &str,
        now: i64,
    ) -> Result<BlockInsert, StoreError> {
        // IMMEDIATE, so a sync writing meanwhile waits instead of failing
        // the upgrade from read to write.
        let tx = self.write_tx()?;
        let there: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM blocked_senders WHERE account_id = ?1 AND kind = ?2 AND value = ?3",
                params![account.0, kind.as_str(), value],
                |r| r.get(0),
            )
            .optional()?;
        if there.is_some() {
            return Ok(BlockInsert::AlreadyThere);
        }
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM blocked_senders WHERE account_id = ?1",
            params![account.0],
            |r| r.get(0),
        )?;
        if usize::try_from(count).unwrap_or(usize::MAX) >= MAX_BLOCKED_SENDERS {
            return Ok(BlockInsert::Full);
        }
        tx.execute(
            "INSERT INTO blocked_senders (account_id, kind, value, created_at) \
             VALUES (?1, ?2, ?3, ?4)",
            params![account.0, kind.as_str(), value, now],
        )?;
        tx.commit()?;
        Ok(BlockInsert::Added)
    }

    /// Unblocks `value`. Returns whether it was blocked.
    pub fn unblock_sender(
        &self,
        account: AccountId,
        kind: BlockKind,
        value: &str,
    ) -> Result<bool, StoreError> {
        let n = self.conn.execute(
            "DELETE FROM blocked_senders WHERE account_id = ?1 AND kind = ?2 AND value = ?3",
            params![account.0, kind.as_str(), value],
        )?;
        Ok(n > 0)
    }

    /// The account's block list, oldest first.
    pub fn blocked_senders(&self, account: AccountId) -> Result<Vec<BlockedSender>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT kind, value, created_at FROM blocked_senders WHERE account_id = ?1 \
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
            out.push(BlockedSender {
                kind: BlockKind::parse(&kind)?,
                value,
                created_at,
            });
        }
        Ok(out)
    }

    /// Whether the account blocks anyone.
    pub fn has_blocked_senders(&self, account: AccountId) -> Result<bool, StoreError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM blocked_senders WHERE account_id = ?1)",
            params![account.0],
            |r| r.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewAccount, Security};

    fn account(store: &Store, email: &str) -> AccountId {
        store
            .insert_account(&NewAccount {
                display_name: "A".into(),
                email: email.into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: email.into(),
            })
            .expect("account")
    }

    #[test]
    fn blocked_senders_are_kept_per_account_and_once() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "a@example.org");
        let b = account(&store, "b@example.org");
        assert!(!store.has_blocked_senders(a).expect("has"));
        assert_eq!(
            store
                .block_sender(a, BlockKind::Address, "ann@example.net", 10)
                .expect("block"),
            BlockInsert::Added
        );
        assert_eq!(
            store
                .block_sender(a, BlockKind::Address, "ann@example.net", 20)
                .expect("block"),
            BlockInsert::AlreadyThere
        );
        store
            .block_sender(a, BlockKind::Domain, "example.net", 30)
            .expect("block");
        assert_eq!(
            store.blocked_senders(a).expect("list"),
            [
                BlockedSender {
                    kind: BlockKind::Address,
                    value: "ann@example.net".into(),
                    created_at: 10
                },
                BlockedSender {
                    kind: BlockKind::Domain,
                    value: "example.net".into(),
                    created_at: 30
                },
            ]
        );
        assert!(store.has_blocked_senders(a).expect("has"));
        assert!(store.blocked_senders(b).expect("list").is_empty());
        assert!(!store.has_blocked_senders(b).expect("has"));

        assert!(store
            .unblock_sender(a, BlockKind::Address, "ann@example.net")
            .expect("unblock"));
        assert!(!store
            .unblock_sender(a, BlockKind::Address, "ann@example.net")
            .expect("unblock"));
        assert_eq!(store.blocked_senders(a).expect("list").len(), 1);
    }

    #[test]
    fn blocked_senders_stop_at_the_cap() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "a@example.org");
        for i in 0..MAX_BLOCKED_SENDERS {
            assert_eq!(
                store
                    .block_sender(a, BlockKind::Address, &format!("s{i}@example.net"), 1)
                    .expect("block"),
                BlockInsert::Added
            );
        }
        assert_eq!(
            store
                .block_sender(a, BlockKind::Domain, "example.com", 2)
                .expect("block"),
            BlockInsert::Full
        );
        // One already there is still "already there", not "full".
        assert_eq!(
            store
                .block_sender(a, BlockKind::Address, "s0@example.net", 2)
                .expect("block"),
            BlockInsert::AlreadyThere
        );
        assert_eq!(
            store.blocked_senders(a).expect("list").len(),
            MAX_BLOCKED_SENDERS
        );
    }

    #[test]
    fn blocked_senders_go_with_their_account() {
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "a@example.org");
        store
            .block_sender(a, BlockKind::Domain, "example.net", 1)
            .expect("block");
        store.delete_account(a).expect("delete");
        assert!(store.blocked_senders(a).expect("list").is_empty());
    }

    #[test]
    fn exact_from_conditions_are_saved_and_read_back() {
        use crate::{NewRule, RuleAction, RuleCondition};
        let store = Store::open_in_memory().expect("store");
        let a = account(&store, "a@example.org");
        let rule = NewRule {
            account_id: Some(a),
            name: "r".into(),
            enabled: true,
            match_all: false,
            stop_processing: false,
            conditions: vec![
                RuleCondition::FromAddress("ann@example.net".into()),
                RuleCondition::FromDomain("xn--bcher-kva.example".into()),
            ],
            actions: vec![RuleAction::Flag],
        };
        let id = store.insert_rule(&rule).expect("rule");
        assert_eq!(store.get_rule(id).expect("get").expect("rule").rule, rule);
    }
}
