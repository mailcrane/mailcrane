//! Changing an account's sender name (#1284): written, then read back by
//! every way the accounts are read.

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

fn account(name: &str, email: &str) -> NewAccount {
    NewAccount {
        display_name: name.into(),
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
fn a_new_name_is_read_back_and_the_other_account_keeps_its_own() -> R {
    let store = Store::open_in_memory()?;
    let ann = store.insert_account(&account("Ann", "ann@example.org"))?;
    let ben = store.insert_account(&account("Ben", "ben@example.org"))?;

    assert!(store.set_account_display_name(ann, "Ann Example")?);

    let read = store.get_account(ann)?.ok_or("ann")?;
    assert_eq!(read.details.display_name, "Ann Example");
    // Nothing else about the account changes.
    assert_eq!(read.details.email, "ann@example.org");
    assert_eq!(read.details.imap_host, "imap.example.org");
    let listed = store.list_accounts()?;
    let names: Vec<_> = listed
        .iter()
        .map(|a| (a.id, a.details.display_name.as_str()))
        .collect();
    assert_eq!(names, vec![(ann, "Ann Example"), (ben, "Ben")]);
    Ok(())
}

#[test]
fn an_empty_name_is_stored_and_a_missing_account_is_reported() -> R {
    let store = Store::open_in_memory()?;
    let ann = store.insert_account(&account("Ann", "ann@example.org"))?;

    assert!(store.set_account_display_name(ann, "")?);
    assert_eq!(
        store.get_account(ann)?.ok_or("ann")?.details.display_name,
        ""
    );

    assert!(!store.set_account_display_name(AccountId(999), "Nobody")?);
    Ok(())
}

#[test]
fn a_local_account_can_be_renamed_too() -> R {
    let store = Store::open_in_memory()?;
    let local = store.insert_local_account(&account("Fixtures", "fixtures@example.org"))?;
    assert!(store.set_account_display_name(local, "Test mail")?);
    assert_eq!(
        store
            .get_account(local)?
            .ok_or("local")?
            .details
            .display_name,
        "Test mail"
    );
    // Still local only.
    assert!(store.is_local_account(local)?);
    Ok(())
}
