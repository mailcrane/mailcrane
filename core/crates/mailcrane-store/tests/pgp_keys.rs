//! OpenPGP keys in the store (#525, ADR 0010).

use mailcrane_store::*;

type R = Result<(), Box<dyn std::error::Error>>;

const ALICE: &str = "871EDE03CA920CBC6F966CF52D4ABA30C34B5E64";
const BOB: &str = "56361740B51AF2B1EF36825E502E6DDB3964C45A";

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

fn key(fpr: &str, account: Option<AccountId>) -> PgpKeyRow {
    PgpKeyRow {
        fingerprint: fpr.into(),
        key_version: 4,
        public_key: vec![0x99, 1, 2, 3],
        primary_user_id: Some("Alice <alice@example.org>".into()),
        created_at: 1_700_000_000,
        added_at: 1_800_000_000,
        account,
        wrapped: None,
    }
}

fn wrapped(policy: i64) -> WrappedPrivate {
    WrappedPrivate {
        ciphertext: vec![7; 48],
        nonce: vec![1; 12],
        policy,
    }
}

#[test]
fn a_key_round_trips_with_its_wrapped_private_part() -> R {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let a = store.insert_account(&account("alice@example.org"))?;
    store.upsert_pgp_public_key(&key(ALICE, Some(a)))?;
    assert!(store.set_pgp_wrapped_private(ALICE, &wrapped(0))?);
    drop(store);
    let store = Store::open(&path)?;
    let got = store.pgp_key(ALICE)?.ok_or("missing")?;
    assert_eq!(got.account, Some(a));
    assert_eq!(got.wrapped, Some(wrapped(0)));
    assert!(store.pgp_wrapped_under(0)?);
    assert!(!store.pgp_wrapped_under(1)?);
    Ok(())
}

#[test]
fn a_refreshed_public_key_keeps_its_wrapped_part_and_account() -> R {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("m.db"))?;
    let a = store.insert_account(&account("alice@example.org"))?;
    store.upsert_pgp_public_key(&key(ALICE, Some(a)))?;
    store.set_pgp_wrapped_private(ALICE, &wrapped(1))?;
    let mut newer = key(ALICE, None);
    newer.public_key = vec![0x99, 9, 9];
    newer.primary_user_id = Some("Alice B <alice@example.org>".into());
    store.upsert_pgp_public_key(&newer)?;
    let got = store.pgp_key(ALICE)?.ok_or("missing")?;
    assert_eq!(got.public_key, vec![0x99, 9, 9]);
    assert_eq!(got.account, Some(a));
    assert_eq!(got.wrapped, Some(wrapped(1)));
    Ok(())
}

#[test]
fn a_key_keeps_its_first_account_and_an_orphan_takes_a_new_one() -> R {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("m.db"))?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let b = store.insert_account(&account("bob@example.org"))?;
    store.upsert_pgp_public_key(&key(ALICE, Some(a)))?;
    store.upsert_pgp_public_key(&key(ALICE, Some(b)))?;
    assert_eq!(store.pgp_key(ALICE)?.ok_or("missing")?.account, Some(a));
    store.upsert_pgp_public_key(&key(BOB, None))?;
    store.upsert_pgp_public_key(&key(BOB, Some(b)))?;
    assert_eq!(store.pgp_key(BOB)?.ok_or("missing")?.account, Some(b));
    Ok(())
}

#[test]
fn removing_the_account_keeps_the_key() -> R {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("m.db"))?;
    let a = store.insert_account(&account("alice@example.org"))?;
    store.upsert_pgp_public_key(&key(ALICE, Some(a)))?;
    store.set_pgp_wrapped_private(ALICE, &wrapped(0))?;
    assert!(store.delete_account(a)?);
    let got = store.pgp_key(ALICE)?.ok_or("key went with the account")?;
    assert_eq!(got.account, None);
    assert!(got.wrapped.is_some());
    Ok(())
}

#[test]
fn clearing_and_deleting() -> R {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("m.db"))?;
    store.upsert_pgp_public_key(&key(ALICE, None))?;
    store.upsert_pgp_public_key(&key(BOB, None))?;
    assert!(
        !store.set_pgp_wrapped_private("0000000000000000000000000000000000000000", &wrapped(0))?
    );
    store.set_pgp_wrapped_private(ALICE, &wrapped(0))?;
    assert!(store.clear_pgp_wrapped_private(ALICE)?);
    assert!(!store.clear_pgp_wrapped_private(ALICE)?);
    assert_eq!(store.pgp_key(ALICE)?.ok_or("missing")?.wrapped, None);
    assert!(!store.pgp_wrapped_under(0)?);
    assert!(store.delete_pgp_key(BOB)?);
    assert!(!store.delete_pgp_key(BOB)?);
    let all: Vec<String> = store
        .pgp_keys()?
        .into_iter()
        .map(|k| k.fingerprint)
        .collect();
    assert_eq!(all, [ALICE]);
    Ok(())
}

#[test]
fn the_table_refuses_bad_rows() -> R {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("m.db"))?;
    // Lower-case, wrong length, and a version that isn't 4 or 6.
    assert!(store
        .upsert_pgp_public_key(&key(&ALICE.to_lowercase(), None))
        .is_err());
    assert!(store.upsert_pgp_public_key(&key("ABCD", None)).is_err());
    let mut v5 = key(ALICE, None);
    v5.key_version = 5;
    assert!(store.upsert_pgp_public_key(&v5).is_err());
    // A wrap with an unknown policy.
    store.upsert_pgp_public_key(&key(ALICE, None))?;
    assert!(store.set_pgp_wrapped_private(ALICE, &wrapped(2)).is_err());
    Ok(())
}

#[test]
fn wrapped_private_debug_shows_no_bytes() {
    let printed = format!("{:?}", wrapped(0));
    assert!(printed.contains("ciphertext_len: 48"));
    assert!(!printed.contains("[7"));
}

#[test]
fn the_screen_lock_setting_round_trips_and_starts_off() -> R {
    // #2030: off for a new account; None and false for one that doesn't exist.
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("m.db");
    let store = Store::open(&path)?;
    let a = store.insert_account(&account("alice@example.org"))?;
    assert_eq!(store.pgp_require_screen_lock(a)?, Some(false));
    assert!(store.set_pgp_require_screen_lock(a, true)?);
    drop(store);
    let store = Store::open(&path)?;
    assert_eq!(store.pgp_require_screen_lock(a)?, Some(true));
    assert!(store.set_pgp_require_screen_lock(a, false)?);
    assert_eq!(store.pgp_require_screen_lock(a)?, Some(false));
    let gone = AccountId(a.0 + 1);
    assert_eq!(store.pgp_require_screen_lock(gone)?, None);
    assert!(!store.set_pgp_require_screen_lock(gone, true)?);
    Ok(())
}

#[test]
fn the_setting_and_the_blobs_commit_or_roll_back_together() -> R {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("m.db"))?;
    let a = store.insert_account(&account("alice@example.org"))?;
    store.upsert_pgp_public_key(&key(ALICE, Some(a)))?;
    store.set_pgp_wrapped_private(ALICE, &wrapped(0))?;
    let failed: Result<(), StoreError> = store.in_transaction(|tx| {
        tx.set_pgp_wrapped_private(ALICE, &wrapped(1))?;
        tx.set_pgp_require_screen_lock(a, true)?;
        Err(StoreError::Invalid { field: "test" })
    });
    assert!(failed.is_err());
    assert_eq!(store.pgp_require_screen_lock(a)?, Some(false));
    assert_eq!(
        store.pgp_key(ALICE)?.ok_or("missing")?.wrapped,
        Some(wrapped(0))
    );
    store.in_transaction(|tx| {
        tx.set_pgp_wrapped_private(ALICE, &wrapped(1))?;
        tx.set_pgp_require_screen_lock(a, true)?;
        Ok(())
    })?;
    assert_eq!(store.pgp_require_screen_lock(a)?, Some(true));
    assert_eq!(
        store.pgp_key(ALICE)?.ok_or("missing")?.wrapped,
        Some(wrapped(1))
    );
    Ok(())
}

#[test]
fn an_accounts_wrapped_keys_are_only_its_own_with_a_secret() -> R {
    const CAROL: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const DAVE: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("m.db"))?;
    let a = store.insert_account(&account("alice@example.org"))?;
    let b = store.insert_account(&account("bob@example.org"))?;
    store.upsert_pgp_public_key(&key(ALICE, Some(a)))?;
    store.set_pgp_wrapped_private(ALICE, &wrapped(0))?;
    // Public only, of the same account.
    store.upsert_pgp_public_key(&key(BOB, Some(a)))?;
    // Another account's.
    store.upsert_pgp_public_key(&key(CAROL, Some(b)))?;
    store.set_pgp_wrapped_private(CAROL, &wrapped(0))?;
    // No account.
    store.upsert_pgp_public_key(&key(DAVE, None))?;
    store.set_pgp_wrapped_private(DAVE, &wrapped(1))?;
    let mine: Vec<_> = store
        .pgp_wrapped_keys_of(a)?
        .into_iter()
        .map(|r| r.fingerprint)
        .collect();
    assert_eq!(mine, [ALICE]);
    Ok(())
}

#[test]
fn removing_an_account_keeps_its_keys_under_their_policy() -> R {
    // #2030 path: the setting goes with the account; its keys stay, wrapped
    // as they were, with no account.
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("m.db"))?;
    let a = store.insert_account(&account("alice@example.org"))?;
    store.set_pgp_require_screen_lock(a, true)?;
    store.upsert_pgp_public_key(&key(ALICE, Some(a)))?;
    store.set_pgp_wrapped_private(ALICE, &wrapped(1))?;
    assert!(store.delete_account(a)?);
    assert_eq!(store.pgp_require_screen_lock(a)?, None);
    let row = store.pgp_key(ALICE)?.ok_or("missing")?;
    assert_eq!(row.account, None);
    assert_eq!(row.wrapped, Some(wrapped(1)));
    assert!(store.pgp_wrapped_keys_of(a)?.is_empty());
    Ok(())
}
