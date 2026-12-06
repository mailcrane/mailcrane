//! JMAP identities (#1661, RFC 8621 §6): who each JMAP account may send
//! as, kept current by sync. See `migrations/0055_jmap_identities.sql`.

use crate::{AccountId, Store, StoreError};
use rusqlite::{params, OptionalExtension};

/// An address of an identity's Reply-To or Bcc.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IdentityAddress {
    pub name: Option<String>,
    pub email: String,
}

/// One stored identity.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoredIdentity {
    /// The server's id for it.
    pub identity_id: String,
    pub name: String,
    /// The address, or `*@domain` for a wildcard identity.
    pub email: String,
    pub reply_to: Vec<IdentityAddress>,
    pub bcc: Vec<IdentityAddress>,
    pub text_signature: String,
    /// Untrusted HTML from the server: sanitise before use.
    pub html_signature: String,
    pub may_delete: bool,
}

/// How to change an account's stored identities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityChange {
    /// Every identity, in order: replaces what is stored.
    Full(Vec<StoredIdentity>),
    /// Created or updated identities (an update keeps its place, a new one
    /// goes last) and destroyed ids.
    Changes {
        changed: Vec<StoredIdentity>,
        destroyed: Vec<String>,
    },
}

/// Addresses as stored: one per line, the address, a tab, then the name.
fn join_addresses(list: &[IdentityAddress]) -> String {
    list.iter()
        .filter(|a| !a.email.contains(['\t', '\n', '\r']))
        .map(|a| {
            let name = a
                .name
                .as_deref()
                .unwrap_or_default()
                .replace(['\t', '\n', '\r'], " ");
            format!("{}\t{name}", a.email)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn split_addresses(text: &str) -> Vec<IdentityAddress> {
    text.lines()
        .filter_map(|l| {
            let (email, name) = l.split_once('\t').unwrap_or((l, ""));
            (!email.is_empty()).then(|| IdentityAddress {
                name: Some(name.to_owned()).filter(|n| !n.trim().is_empty()),
                email: email.to_owned(),
            })
        })
        .collect()
}

fn upsert(
    tx: &rusqlite::Transaction<'_>,
    account: AccountId,
    i: &StoredIdentity,
    position: i64,
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT INTO jmap_identities (account_id, identity_id, position, name, email, \
         reply_to, bcc, text_signature, html_signature, may_delete) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
         ON CONFLICT (account_id, identity_id) DO UPDATE SET name = excluded.name, \
         email = excluded.email, reply_to = excluded.reply_to, bcc = excluded.bcc, \
         text_signature = excluded.text_signature, html_signature = excluded.html_signature, \
         may_delete = excluded.may_delete",
        params![
            account.0,
            i.identity_id,
            position,
            i.name,
            i.email,
            join_addresses(&i.reply_to),
            join_addresses(&i.bcc),
            i.text_signature,
            i.html_signature,
            i.may_delete
        ],
    )?;
    Ok(())
}

impl Store {
    /// The account's identities, in the server's order.
    pub fn jmap_identities(&self, account: AccountId) -> Result<Vec<StoredIdentity>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT identity_id, name, email, reply_to, bcc, text_signature, html_signature, \
             may_delete FROM jmap_identities WHERE account_id = ?1 ORDER BY position, rowid",
        )?;
        let rows = stmt.query_map(params![account.0], |r| {
            Ok(StoredIdentity {
                identity_id: r.get(0)?,
                name: r.get(1)?,
                email: r.get(2)?,
                reply_to: split_addresses(&r.get::<_, String>(3)?),
                bcc: split_addresses(&r.get::<_, String>(4)?),
                text_signature: r.get(5)?,
                html_signature: r.get(6)?,
                may_delete: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The Identity state the stored identities were read at.
    pub fn jmap_identity_state(&self, account: AccountId) -> Result<Option<String>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT state FROM jmap_identity_state WHERE account_id = ?1",
                params![account.0],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Applies `change` and records `state`, in one transaction. Nothing is
    /// written for an account that no longer exists (removed while the
    /// identities loaded): returns `false` then.
    pub fn apply_jmap_identities(
        &self,
        account: AccountId,
        change: &IdentityChange,
        state: &str,
    ) -> Result<bool, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM accounts WHERE id = ?1)",
            params![account.0],
            |r| r.get(0),
        )?;
        if !exists {
            return Ok(false);
        }
        match change {
            IdentityChange::Full(list) => {
                tx.execute(
                    "DELETE FROM jmap_identities WHERE account_id = ?1",
                    params![account.0],
                )?;
                for (n, i) in list.iter().enumerate() {
                    upsert(&tx, account, i, i64::try_from(n).unwrap_or(i64::MAX))?;
                }
            }
            IdentityChange::Changes { changed, destroyed } => {
                for gone in destroyed {
                    tx.execute(
                        "DELETE FROM jmap_identities WHERE account_id = ?1 AND identity_id = ?2",
                        params![account.0, gone],
                    )?;
                }
                for i in changed {
                    let next: i64 = tx.query_row(
                        "SELECT COALESCE(MAX(position) + 1, 0) FROM jmap_identities \
                         WHERE account_id = ?1",
                        params![account.0],
                        |r| r.get(0),
                    )?;
                    upsert(&tx, account, i, next)?;
                }
            }
        }
        tx.execute(
            "INSERT INTO jmap_identity_state (account_id, state) VALUES (?1, ?2) \
             ON CONFLICT (account_id) DO UPDATE SET state = excluded.state",
            params![account.0, state],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Forgets the account's identities, as for an account whose server no
    /// longer offers sending.
    pub fn clear_jmap_identities(&self, account: AccountId) -> Result<(), StoreError> {
        // Both or neither: a state left without its list would only ask
        // for changes next time, never the whole list (#1675 self-review).
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM jmap_identities WHERE account_id = ?1",
            params![account.0],
        )?;
        tx.execute(
            "DELETE FROM jmap_identity_state WHERE account_id = ?1",
            params![account.0],
        )?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewAccount, Security};

    fn store_with_account() -> (Store, AccountId) {
        let store = Store::open_in_memory().expect("store");
        let a = NewAccount {
            display_name: "Alice".into(),
            email: "alice@example.org".into(),
            imap_host: String::new(),
            imap_port: 0,
            imap_security: Security::Tls,
            smtp_host: String::new(),
            smtp_port: 0,
            smtp_security: Security::Tls,
            username: String::new(),
        };
        let id = store
            .insert_jmap_account(&a, "https://mail.example.org/.well-known/jmap")
            .expect("account");
        (store, id)
    }

    fn identity(id: &str, email: &str) -> StoredIdentity {
        StoredIdentity {
            identity_id: id.into(),
            name: id.to_uppercase(),
            email: email.into(),
            ..StoredIdentity::default()
        }
    }

    #[test]
    fn identities_are_kept_in_order_with_every_field() {
        let (store, a) = store_with_account();
        let mut admin = identity("id-admin", "admin@example.org");
        admin.reply_to = vec![IdentityAddress {
            name: Some("Desk".into()),
            email: "desk@example.org".into(),
        }];
        admin.bcc = vec![IdentityAddress {
            name: None,
            email: "archive@example.org".into(),
        }];
        admin.text_signature = "Line 1\nLine 2".into();
        admin.html_signature = "<b>x</b>".into();
        admin.may_delete = true;
        let full = IdentityChange::Full(vec![identity("id-1", "alice@example.org"), admin.clone()]);
        assert!(store.apply_jmap_identities(a, &full, "i1").expect("apply"));
        let got = store.jmap_identities(a).expect("list");
        assert_eq!(got.len(), 2);
        assert_eq!(got[1], admin);
        assert_eq!(
            store.jmap_identity_state(a).expect("state").as_deref(),
            Some("i1")
        );
    }

    #[test]
    fn changes_update_in_place_add_last_and_remove() {
        let (store, a) = store_with_account();
        let full = IdentityChange::Full(vec![
            identity("id-1", "alice@example.org"),
            identity("id-2", "bob@example.org"),
        ]);
        store.apply_jmap_identities(a, &full, "i1").expect("full");
        let mut renamed = identity("id-1", "alice@example.org");
        renamed.name = "Alice Smith".into();
        let change = IdentityChange::Changes {
            changed: vec![identity("id-3", "sales@example.org"), renamed],
            destroyed: vec!["id-2".into()],
        };
        store
            .apply_jmap_identities(a, &change, "i2")
            .expect("changes");
        let got = store.jmap_identities(a).expect("list");
        let ids: Vec<&str> = got.iter().map(|i| i.identity_id.as_str()).collect();
        assert_eq!(ids, ["id-1", "id-3"]);
        assert_eq!(got[0].name, "Alice Smith");
        assert_eq!(
            store.jmap_identity_state(a).expect("state").as_deref(),
            Some("i2")
        );
    }

    #[test]
    fn nothing_is_written_for_a_removed_account_and_removal_cascades() {
        let (store, a) = store_with_account();
        let full = IdentityChange::Full(vec![identity("id-1", "alice@example.org")]);
        store.apply_jmap_identities(a, &full, "i1").expect("apply");
        assert!(store.delete_account(a).expect("delete"));
        assert!(store.jmap_identities(a).expect("list").is_empty());
        assert_eq!(store.jmap_identity_state(a).expect("state"), None);
        assert!(!store.apply_jmap_identities(a, &full, "i2").expect("apply"));
        assert!(store.jmap_identities(a).expect("list").is_empty());
    }
}
