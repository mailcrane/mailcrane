//! Account ids are never reused (#518, docs/decisions/0013-account-ids-never-reused.md).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn account(email: &str) -> NewAccount {
    NewAccount {
        display_name: "Ann".into(),
        email: email.into(),
        imap_host: "imap.example.org".into(),
        imap_port: 993,
        imap_security: Security::Tls,
        smtp_host: "smtp.example.org".into(),
        smtp_port: 465,
        smtp_security: Security::Tls,
        username: email.into(),
    }
}

#[test]
fn removing_the_newest_account_never_hands_its_id_to_the_next() -> R {
    // With a plain INTEGER PRIMARY KEY, SQLite gave the next account the
    // highest id again once it was deleted.
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let first = store.insert_account(&account("a@example.org"))?;
    // A new install starts at 1: the margin is only for ids removed before the upgrade.
    assert_eq!(first.0, 1);
    let second = store.insert_account(&account("b@example.org"))?;
    assert!(store.delete_account(second)?);
    let third = store.insert_account(&account("c@example.org"))?;
    assert!(third.0 > second.0, "{third:?} reused {second:?}");
    // Across a reopen too: the high-water mark is in the file.
    assert!(store.delete_account(third)?);
    drop(store);
    let store = Store::open(&path)?;
    let fourth = store.insert_local_account(&account("d@example.org"))?;
    assert!(fourth.0 > third.0, "{fourth:?} reused {third:?}");
    assert_eq!(
        store
            .list_accounts()?
            .iter()
            .map(|a| a.id)
            .collect::<Vec<_>>(),
        [first, fourth]
    );
    Ok(())
}
