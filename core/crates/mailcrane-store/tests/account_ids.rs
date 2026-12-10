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

#[test]
fn a_signed_out_scope_is_kept_until_the_account_signs_in_again() -> R {
    // #766: per scope, the first rejection's time kept, cleared all at once, gone with the account.
    use mailcrane_store::{SignInMethod, SignInScope};
    let store = Store::open_in_memory()?;
    let id = store.insert_account(&account("ann@example.org"))?;
    assert!(store.sign_in_needed(id)?.is_empty());
    assert!(store.set_sign_in_needed(id, SignInScope::Sending, SignInMethod::Password, 100)?);
    assert!(store.set_sign_in_needed(id, SignInScope::Receiving, SignInMethod::Password, 200)?);
    assert!(store.set_sign_in_needed(id, SignInScope::Sending, SignInMethod::Password, 300)?);
    let needed = store.sign_in_needed(id)?;
    assert_eq!(
        needed
            .iter()
            .map(|n| (n.scope, n.since))
            .collect::<Vec<_>>(),
        [(SignInScope::Receiving, 200), (SignInScope::Sending, 100)],
        "receiving first; the first rejection's time is kept"
    );
    assert!(store.needs_sign_in_for(id, SignInScope::Sending)?);
    assert!(!store.needs_sign_in_for(id, SignInScope::Rules)?);
    store.clear_sign_in_needed(id)?;
    assert!(store.sign_in_needed(id)?.is_empty());
    store.set_sign_in_needed(id, SignInScope::Rules, SignInMethod::OAuth, 400)?;
    store.delete_account(id)?;
    assert!(!store.set_sign_in_needed(id, SignInScope::Rules, SignInMethod::OAuth, 500)?);
    Ok(())
}

#[test]
fn a_rejection_read_before_signing_in_again_isnt_recorded() -> R {
    // #1820: a rejection of a credential read before the account signed in
    // again (`clear_sign_in_needed`, from any connection to the database)
    // is of the credential the sign-in replaced.
    use mailcrane_store::{SignInMethod, SignInScope};
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("mail.db");
    let store = Store::open(&path)?;
    let id = store.insert_account(&account("ann@example.org"))?;
    let before = store.sign_in_epoch(id);
    Store::open(&path)?.clear_sign_in_needed(id)?;
    let (scope, method) = (SignInScope::Receiving, SignInMethod::OAuth);
    assert!(!store.set_sign_in_needed_since(id, scope, method, 100, before)?);
    assert!(store.sign_in_needed(id)?.is_empty());
    let after = store.sign_in_epoch(id);
    assert_ne!(before, after);
    assert!(store.set_sign_in_needed_since(id, scope, method, 200, after)?);
    assert!(store.needs_sign_in_for(id, scope)?);
    // Putting sign-outs back after a failed change isn't a sign-in (#1872
    // review): a rejection of the unchanged credential is still recorded.
    store.clear_sign_in_needed_unchanged(id)?;
    assert_eq!(store.sign_in_epoch(id), after);
    assert!(store.set_sign_in_needed_since(id, scope, method, 300, after)?);
    Ok(())
}
