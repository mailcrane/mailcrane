//! JMAP identities for compose's From picker (#1661, RFC 8621 §6): who each
//! JMAP account may send as, as the last sync stored them. An IMAP account
//! has none and is sent from its own address.

use mailcrane_core::compose as core;
use mailcrane_store::{AccountId, Store, StoredIdentity};

use crate::sync::{SyncErrorKind, SyncFailure};

/// The identity a message is sent as: its server id, and the address sent
/// from (the identity's own, or for a wildcard identity the matched one).
/// Keep it on the draft from `prepare_reply` or `default_identity` until
/// the user picks another.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ComposeIdentity {
    pub identity_id: String,
    pub email: String,
}

impl From<ComposeIdentity> for core::ComposeIdentity {
    fn from(i: ComposeIdentity) -> Self {
        Self {
            identity_id: i.identity_id,
            email: i.email,
        }
    }
}

impl From<core::ComposeIdentity> for ComposeIdentity {
    fn from(i: core::ComposeIdentity) -> Self {
        Self {
            identity_id: i.identity_id,
            email: i.email,
        }
    }
}

/// One identity of a JMAP account, for the From picker.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct IdentitySummary {
    pub identity_id: String,
    /// May be empty: show the address alone then. As From sends it: one
    /// the server set with a bidi override comes without it (#1831).
    pub name: String,
    /// The address, or `*@domain` for a wildcard identity, which the
    /// picker never lists as an address (`is_wildcard`).
    pub email: String,
    pub is_wildcard: bool,
    /// The identity's Bcc as entries for the Bcc field (`Name <email>`):
    /// put there when the identity is chosen, so no copy goes out unseen.
    /// The send takes the field as it is: one taken out gets no copy.
    pub bcc: Vec<String>,
    /// The identity's Reply-To as entries, to show; the send writes it.
    pub reply_to: Vec<String>,
    /// The signature to swap in (plain text; an HTML one is sanitised and
    /// turned into text). Empty: use the account's own signature.
    pub signature: String,
}

fn summary(i: &StoredIdentity) -> IdentitySummary {
    IdentitySummary {
        identity_id: i.identity_id.clone(),
        name: mailcrane_core::account::display_name::shown_display_name(&i.name),
        email: i.email.clone(),
        is_wildcard: i.email.starts_with("*@"),
        bcc: core::identity_entries(&i.bcc),
        reply_to: core::identity_entries(&i.reply_to),
        signature: core::identity_signature(i),
    }
}

fn storage() -> SyncFailure {
    SyncFailure::Failed {
        kind: SyncErrorKind::Storage,
    }
}

/// The account's identities in the server's order; empty for an IMAP or
/// local account, or a JMAP one not synced yet. Two identities may share
/// an address: both are listed.
#[uniffi::export]
pub fn list_identities(
    db_path: String,
    account_id: i64,
) -> Result<Vec<IdentitySummary>, SyncFailure> {
    let store = Store::open(&db_path).map_err(|_| storage())?;
    let list = store
        .jmap_identities(AccountId(account_id))
        .map_err(|_| storage())?;
    Ok(list.iter().map(summary).collect())
}

/// The identity a new message from the account starts with: the one whose
/// address is the account's, else the first that isn't a wildcard. `None`
/// when the account has none: send from the account's address. A reply's
/// default comes with it from `prepare_reply`.
#[uniffi::export]
pub fn default_identity(
    db_path: String,
    account_id: i64,
) -> Result<Option<ComposeIdentity>, SyncFailure> {
    let store = Store::open(&db_path).map_err(|_| storage())?;
    let account = AccountId(account_id);
    let Some(details) = store.get_account(account).map_err(|_| storage())? else {
        return Ok(None);
    };
    let list = store.jmap_identities(account).map_err(|_| storage())?;
    Ok(core::default_identity(&list, &details.details.email, None, None, &[]).map(Into::into))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{IdentityAddress, IdentityChange, NewAccount, Security};

    fn jmap_account(store: &Store) -> AccountId {
        store
            .insert_jmap_account(
                &NewAccount {
                    display_name: "Alice".into(),
                    email: "alice@example.org".into(),
                    imap_host: String::new(),
                    imap_port: 0,
                    imap_security: Security::Tls,
                    smtp_host: String::new(),
                    smtp_port: 0,
                    smtp_security: Security::Tls,
                    username: "alice@example.org".into(),
                },
                "https://jmap.example.org/session",
            )
            .expect("account")
    }

    fn identity(id: &str, email: &str) -> StoredIdentity {
        StoredIdentity {
            identity_id: id.into(),
            name: format!("Name {id}"),
            email: email.into(),
            ..StoredIdentity::default()
        }
    }

    /// #1831: an identity name the server set with a bidi override is listed
    /// for the From picker as From sends it.
    #[test]
    fn an_identity_name_with_a_bidi_override_is_listed_without_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("i.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let a = jmap_account(&store);
        let list = vec![
            StoredIdentity {
                name: "Ann \u{202E}moc".into(),
                ..identity("id-1", "alice@example.org")
            },
            StoredIdentity {
                name: "\u{2066}\u{2069}".into(),
                ..identity("id-2", "ann@example.org")
            },
        ];
        store
            .apply_jmap_identities(a, &IdentityChange::Full(list), "s1")
            .expect("stored");
        let got = list_identities(path, a.0).expect("identities");
        let names: Vec<_> = got.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["Ann moc", ""]);
    }

    #[test]
    fn identities_list_with_bcc_and_signature_and_give_the_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("i.db").to_string_lossy().into_owned();
        let store = Store::open(&path).expect("store");
        let a = jmap_account(&store);
        assert_eq!(list_identities(path.clone(), a.0), Ok(vec![]));
        assert_eq!(default_identity(path.clone(), a.0), Ok(None));

        let admin = StoredIdentity {
            bcc: vec![IdentityAddress {
                name: None,
                email: "archive@example.org".into(),
            }],
            html_signature: "<p>Admin</p><img src=\"https://example.com/t.png\">".into(),
            ..identity("id-admin", "admin@example.org")
        };
        let list = vec![
            admin,
            identity("id-any", "*@example.com"),
            identity("id-1", "alice@example.org"),
        ];
        store
            .apply_jmap_identities(a, &IdentityChange::Full(list), "s1")
            .expect("stored");
        let got = list_identities(path.clone(), a.0).expect("identities");
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].bcc, vec!["archive@example.org"]);
        assert_eq!(got[0].signature, "Admin");
        assert!(got[1].is_wildcard);
        assert_eq!(
            default_identity(path.clone(), a.0),
            Ok(Some(ComposeIdentity {
                identity_id: "id-1".into(),
                email: "alice@example.org".into(),
            }))
        );
        assert_eq!(default_identity(path, 999), Ok(None));
    }
}
