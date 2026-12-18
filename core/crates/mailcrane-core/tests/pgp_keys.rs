//! Managing the user's own keys (#2030): the screen-lock setting and its re-wrap, the locked secret
//! export, the dry run of removing unusable keys, and generating for an account's address.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;

use mailcrane_core::pgp::{self, PgpError};
use mailcrane_core::secret_at_rest::{KeyState, KeyWrap, WrapError, WrapPolicy, Wrapped};
use mailcrane_pgp::KeyError;
use mailcrane_store::{
    AccountId, IdentityChange, NewAccount, Security, Store, StoredIdentity, WrappedPrivate,
};
use mailcrane_testkit::MemoryKeyWrap;
use zeroize::Zeroizing;

const NOW: i64 = 1_800_000_000;
/// alice in `tests/fixtures/pgp/fingerprints.txt`.
const ALICE: &str = "7C6021C9856002955781935A0392472B7828E123";
const PASSPHRASE: &[u8] = b"example export passphrase";

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn new_account(store: &Store, email: &str) -> AccountId {
    store
        .insert_account(&NewAccount {
            display_name: "Ann".into(),
            email: email.into(),
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            imap_security: Security::Tls,
            smtp_host: "smtp.example.org".into(),
            smtp_port: 465,
            smtp_security: Security::Tls,
            username: email.into(),
        })
        .unwrap()
}

/// What the fake saw.
#[derive(Default, Debug)]
struct Calls {
    key_state: usize,
    create: usize,
    delete: usize,
    wraps: Vec<WrapPolicy>,
    unwraps: Vec<WrapPolicy>,
}

/// [`MemoryKeyWrap`] that counts every call, can fail the Nth `wrap`, can need the screen lock for
/// one policy, and can panic on `unwrap`.
#[derive(Default)]
struct Counting {
    inner: MemoryKeyWrap,
    calls: Mutex<Calls>,
    fail_wrap_at: Mutex<Option<usize>>,
    locked: Mutex<Option<WrapPolicy>>,
    panic_on_unwrap: bool,
}

impl Counting {
    fn reset(&self) {
        *self.calls.lock().unwrap() = Calls::default();
    }
    fn calls(&self) -> std::sync::MutexGuard<'_, Calls> {
        self.calls.lock().unwrap()
    }
    fn needs_screen_lock(&self, policy: WrapPolicy) -> bool {
        *self.locked.lock().unwrap() == Some(policy)
    }
}

impl KeyWrap for Counting {
    fn key_state(&self, policy: WrapPolicy) -> Result<KeyState, WrapError> {
        self.calls().key_state += 1;
        self.inner.key_state(policy)
    }
    fn create_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.calls().create += 1;
        self.inner.create_key(policy)
    }
    fn delete_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.calls().delete += 1;
        self.inner.delete_key(policy)
    }
    fn wrap(&self, policy: WrapPolicy, aad: &[u8], plaintext: &[u8]) -> Result<Wrapped, WrapError> {
        let n = {
            let mut calls = self.calls();
            calls.wraps.push(policy);
            calls.wraps.len()
        };
        if *self.fail_wrap_at.lock().unwrap() == Some(n) {
            return Err(WrapError::Failed {
                reason: "test".into(),
            });
        }
        if self.needs_screen_lock(policy) {
            return Err(WrapError::AuthenticationRequired);
        }
        self.inner.wrap(policy, aad, plaintext)
    }
    fn unwrap(
        &self,
        policy: WrapPolicy,
        aad: &[u8],
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, WrapError> {
        assert!(!self.panic_on_unwrap, "unwrap called");
        self.calls().unwraps.push(policy);
        if self.needs_screen_lock(policy) {
            return Err(WrapError::AuthenticationRequired);
        }
        self.inner.unwrap(policy, aad, nonce, ciphertext)
    }
}

/// Every wrapped blob in the store, by fingerprint.
fn blobs(store: &Store) -> Vec<(String, Option<WrappedPrivate>)> {
    store
        .pgp_keys()
        .unwrap()
        .into_iter()
        .map(|r| (r.fingerprint, r.wrapped))
        .collect()
}

fn policy_of(store: &Store, fingerprint: &str) -> i64 {
    store
        .pgp_key(fingerprint)
        .unwrap()
        .unwrap()
        .wrapped
        .unwrap()
        .policy
}

/// `n` new keys for the account, under its current policy.
fn generate_keys(store: &Store, kw: &dyn KeyWrap, account: AccountId, n: usize) -> Vec<String> {
    (0..n)
        .map(|i| {
            let uid = format!("Key {i} <ann@example.org>");
            let policy = pgp::policy_for(store, account).unwrap();
            pgp::generate(store, kw, &uid, Some(account), policy, NOW).unwrap()
        })
        .collect()
}

#[test]
fn on_off_on_rewraps_every_key_under_the_new_policy() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    let policy = pgp::policy_for(&store, a).unwrap();
    assert_eq!(policy, WrapPolicy::Plain);
    pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        Some(a),
        policy,
        NOW,
    )
    .unwrap();
    let mine = generate_keys(&store, &kw, a, 1);
    let keys = [ALICE.to_string(), mine[0].clone()];
    for (require, policy) in [
        (true, WrapPolicy::ScreenLock),
        (false, WrapPolicy::Plain),
        (true, WrapPolicy::ScreenLock),
    ] {
        kw.reset();
        pgp::set_screen_lock(&store, &kw, a, require).unwrap();
        assert_eq!(store.pgp_require_screen_lock(a).unwrap(), Some(require));
        assert_eq!(kw.calls().wraps, vec![policy; 2], "one wrap per key");
        for fp in &keys {
            assert_eq!(policy_of(&store, fp), policy.code());
            assert_eq!(
                &pgp::secret_key(&store, &kw, fp).unwrap().info().fingerprint,
                fp
            );
        }
        // The list reports the protection from the same rows, without unwrapping.
        let listed = pgp::list(&store).unwrap();
        assert_eq!(listed.len(), 2);
        assert!(listed.iter().all(|k| k.policy == Some(policy)));
    }
    pgp::import(
        &store,
        &kw,
        &fixture("bob-rsa.pub.asc"),
        None,
        Some(a),
        policy,
        NOW,
    )
    .unwrap();
    let public = pgp::list(&store).unwrap();
    assert_eq!(
        public.iter().filter(|k| k.policy.is_none()).count(),
        1,
        "no secret, no policy"
    );
}

#[test]
fn a_failure_on_the_third_of_five_keys_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    let keys = generate_keys(&store, &kw, a, 5);
    let before = blobs(&store);
    kw.reset();
    *kw.fail_wrap_at.lock().unwrap() = Some(3);
    assert!(matches!(
        pgp::set_screen_lock(&store, &kw, a, true),
        Err(PgpError::Platform)
    ));
    assert_eq!(kw.calls().wraps.len(), 3, "stopped at the failure");
    assert_eq!(blobs(&store), before, "every blob byte-identical");
    assert_eq!(store.pgp_require_screen_lock(a).unwrap(), Some(false));
    *kw.fail_wrap_at.lock().unwrap() = None;
    for fp in &keys {
        assert_eq!(policy_of(&store, fp), WrapPolicy::Plain.code());
        pgp::secret_key(&store, &kw, fp).unwrap();
    }
}

#[test]
fn a_cancelled_screen_lock_prompt_changes_nothing_and_a_retry_works() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    let keys = generate_keys(&store, &kw, a, 2);
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    let before = blobs(&store);
    // Turning it off needs the screen lock to unwrap.
    *kw.locked.lock().unwrap() = Some(WrapPolicy::ScreenLock);
    assert!(matches!(
        pgp::set_screen_lock(&store, &kw, a, false),
        Err(PgpError::AuthenticationRequired)
    ));
    assert_eq!(blobs(&store), before);
    assert_eq!(store.pgp_require_screen_lock(a).unwrap(), Some(true));
    // After the prompt, the same call again.
    *kw.locked.lock().unwrap() = None;
    pgp::set_screen_lock(&store, &kw, a, false).unwrap();
    for fp in &keys {
        assert_eq!(policy_of(&store, fp), WrapPolicy::Plain.code());
    }
}

#[test]
fn turning_it_on_needs_the_screen_lock_to_wrap_and_changes_nothing_without() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    generate_keys(&store, &kw, a, 1);
    let before = blobs(&store);
    *kw.locked.lock().unwrap() = Some(WrapPolicy::ScreenLock);
    assert!(matches!(
        pgp::set_screen_lock(&store, &kw, a, true),
        Err(PgpError::AuthenticationRequired)
    ));
    assert_eq!(blobs(&store), before);
    assert_eq!(store.pgp_require_screen_lock(a).unwrap(), Some(false));
}

#[test]
fn with_no_key_to_rewrap_the_platform_is_never_asked() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting {
        panic_on_unwrap: true,
        ..Counting::default()
    };
    let a = new_account(&store, "ann@example.org");
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    assert_eq!(store.pgp_require_screen_lock(a).unwrap(), Some(true));
    let calls = kw.calls();
    assert_eq!(
        (
            calls.key_state,
            calls.create,
            calls.delete,
            calls.wraps.len()
        ),
        (0, 0, 0, 0),
        "{calls:?}"
    );
}

#[test]
fn setting_the_current_value_again_wraps_and_unwraps_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    generate_keys(&store, &kw, a, 2);
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    let before = blobs(&store);
    kw.reset();
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    {
        let calls = kw.calls();
        assert_eq!(
            (
                calls.create,
                calls.delete,
                calls.wraps.len(),
                calls.unwraps.len()
            ),
            (0, 0, 0, 0),
            "{calls:?}"
        );
    }
    assert_eq!(blobs(&store), before);
    assert_eq!(store.pgp_require_screen_lock(a).unwrap(), Some(true));
}

#[test]
fn other_accounts_keys_and_keys_without_an_account_are_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    let b = new_account(&store, "bea@example.org");
    let gone = new_account(&store, "cat@example.org");
    let mine = generate_keys(&store, &kw, a, 1);
    let bs = generate_keys(&store, &kw, b, 1);
    let orphan = generate_keys(&store, &kw, gone, 1);
    assert!(store.delete_account(gone).unwrap());
    let untouched = |store: &Store| {
        blobs(store)
            .into_iter()
            .filter(|(fp, _)| *fp == bs[0] || *fp == orphan[0])
            .collect::<Vec<_>>()
    };
    let before = untouched(&store);
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    assert_eq!(untouched(&store), before);
    assert_eq!(policy_of(&store, &mine[0]), WrapPolicy::ScreenLock.code());
    assert_eq!(store.pgp_require_screen_lock(b).unwrap(), Some(false));
    // The orphan still unwraps under the policy it had.
    pgp::secret_key(&store, &kw, &orphan[0]).unwrap();
}

#[test]
fn an_unknown_policy_code_is_damage_and_nothing_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let store = Store::open(&path).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    let keys = generate_keys(&store, &kw, a, 2);
    // The schema refuses the code; a damaged file needn't have.
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute_batch("PRAGMA ignore_check_constraints = ON")
        .unwrap();
    raw.execute(
        "UPDATE pgp_keys SET wrap_policy = 5 WHERE fingerprint = ?1",
        [&keys[1]],
    )
    .unwrap();
    drop(raw);
    let before = blobs(&store);
    kw.reset();
    assert!(matches!(
        pgp::set_screen_lock(&store, &kw, a, true),
        Err(PgpError::SecretDamaged)
    ));
    assert_eq!(blobs(&store), before);
    assert_eq!(store.pgp_require_screen_lock(a).unwrap(), Some(false));
    let calls = kw.calls();
    assert_eq!(
        (calls.wraps.len(), calls.unwraps.len()),
        (0, 0),
        "{calls:?}"
    );
}

#[test]
fn a_missing_target_platform_key_is_made_once_not_per_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    generate_keys(&store, &kw, a, 3);
    kw.reset();
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    assert_eq!(kw.calls().create, 1);
}

#[test]
fn an_error_inside_the_commit_leaves_the_old_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let store = Store::open(&path).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    let keys = generate_keys(&store, &kw, a, 2);
    let before = blobs(&store);
    // The setting is written after the blobs: refusing it fails the transaction late.
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER refuse BEFORE UPDATE OF pgp_require_screen_lock ON accounts \
         BEGIN SELECT RAISE(ABORT, 'test'); END;",
    )
    .unwrap();
    assert!(matches!(
        pgp::set_screen_lock(&store, &kw, a, true),
        Err(PgpError::Store(_))
    ));
    assert_eq!(blobs(&store), before);
    raw.execute_batch("DROP TRIGGER refuse").unwrap();
    assert_eq!(store.pgp_require_screen_lock(a).unwrap(), Some(false));
    for fp in &keys {
        pgp::secret_key(&store, &kw, fp).unwrap();
    }
}

#[test]
fn keys_made_or_imported_after_the_switch_use_the_screen_lock_policy() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    let made = pgp::generate_for_address(&store, &kw, a, "ann@example.org", "Ann", NOW).unwrap();
    let policy = pgp::policy_for(&store, a).unwrap();
    pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        Some(a),
        policy,
        NOW,
    )
    .unwrap();
    assert_eq!(policy_of(&store, &made), WrapPolicy::ScreenLock.code());
    assert_eq!(policy_of(&store, ALICE), WrapPolicy::ScreenLock.code());
}

#[test]
fn an_unknown_account_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    let none = AccountId(a.0 + 1);
    assert!(matches!(
        pgp::policy_for(&store, none),
        Err(PgpError::NotFound)
    ));
    assert!(matches!(
        pgp::set_screen_lock(&store, &kw, none, true),
        Err(PgpError::NotFound)
    ));
    assert!(matches!(
        pgp::generate_for_address(&store, &kw, none, "ann@example.org", "", NOW),
        Err(PgpError::NotFound)
    ));
}

#[test]
fn removing_an_account_leaves_its_keys_unwrapping_under_their_policy() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let a = new_account(&store, "ann@example.org");
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    let fp = pgp::generate_for_address(&store, &kw, a, "ann@example.org", "Ann", NOW).unwrap();
    assert!(store.delete_account(a).unwrap());
    assert_eq!(store.pgp_require_screen_lock(a).unwrap(), None);
    assert_eq!(policy_of(&store, &fp), WrapPolicy::ScreenLock.code());
    pgp::secret_key(&store, &kw, &fp).unwrap();
}

#[test]
fn the_dry_run_counts_what_removal_clears_and_never_unwraps() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting {
        panic_on_unwrap: true,
        ..Counting::default()
    };
    let a = new_account(&store, "ann@example.org");
    let b = new_account(&store, "bea@example.org");
    generate_keys(&store, &kw, a, 2);
    // b's key under the screen lock, then that platform key lost: b's only.
    store.set_pgp_require_screen_lock(b, true).unwrap();
    pgp::generate(
        &store,
        &kw,
        "Bea <bea@example.org>",
        Some(b),
        WrapPolicy::ScreenLock,
        NOW,
    )
    .unwrap();
    assert_eq!(pgp::unusable_secret_key_count(&store, &kw).unwrap(), 0);
    kw.inner.invalidate(WrapPolicy::ScreenLock);
    let counted = pgp::unusable_secret_key_count(&store, &kw).unwrap();
    assert_eq!(counted, 1);
    // A dry run: nothing cleared.
    assert_eq!(pgp::unusable_secret_key_count(&store, &kw).unwrap(), 1);
    assert_eq!(
        pgp::remove_unusable_secret_keys(&store, &kw).unwrap(),
        counted
    );
    assert_eq!(pgp::unusable_secret_key_count(&store, &kw).unwrap(), 0);
    // The Plain policy's key was asked once per call, never unwrapped.
    assert!(kw.calls().unwraps.is_empty());
}

#[test]
fn the_secret_export_unlocks_with_its_passphrase_to_the_same_key() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let a = new_account(&store, "ann@example.org");
    pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        Some(a),
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let out = pgp::export_secret(&store, &kw, ALICE, PASSPHRASE).unwrap();
    let mut keys = mailcrane_pgp::parse_keys(&out).unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].secret_state(), mailcrane_pgp::SecretState::Locked);
    let back = mailcrane_pgp::unlock(keys.remove(0), Some(PASSPHRASE)).unwrap();
    assert_eq!(back.info().fingerprint, ALICE);
}

#[test]
fn a_bad_new_passphrase_is_refused_before_the_key_is_unwrapped() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting {
        panic_on_unwrap: true,
        ..Counting::default()
    };
    let a = new_account(&store, "ann@example.org");
    pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        Some(a),
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    for (pass, want) in [
        (&b""[..], KeyError::PassphraseEmpty),
        (&b"1234567"[..], KeyError::PassphraseTooShort),
        (&[b'x'; 1025][..], KeyError::PassphraseTooLong),
    ] {
        match pgp::export_secret(&store, &kw, ALICE, pass) {
            Err(PgpError::Key(got)) => {
                assert_eq!(std::mem::discriminant(&got), std::mem::discriminant(&want))
            }
            other => panic!("{:?}", other.map(|_| ())),
        }
    }
}

#[test]
fn a_secret_export_of_a_public_key_or_under_a_locked_policy_fails_typed() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    pgp::import(
        &store,
        &kw,
        &fixture("alice.pub.asc"),
        None,
        Some(a),
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    assert!(matches!(
        pgp::export_secret(&store, &kw, ALICE, PASSPHRASE),
        Err(PgpError::NotFound)
    ));
    assert!(matches!(
        pgp::export_secret(
            &store,
            &kw,
            "0000000000000000000000000000000000000000",
            PASSPHRASE
        ),
        Err(PgpError::NotFound)
    ));
    store.set_pgp_require_screen_lock(a, true).unwrap();
    let fp = pgp::generate(
        &store,
        &kw,
        "Ann <ann@example.org>",
        Some(a),
        WrapPolicy::ScreenLock,
        NOW,
    )
    .unwrap();
    *kw.locked.lock().unwrap() = Some(WrapPolicy::ScreenLock);
    assert!(matches!(
        pgp::export_secret(&store, &kw, &fp, PASSPHRASE),
        Err(PgpError::AuthenticationRequired)
    ));
}

fn primary_user_id(store: &Store, fp: &str) -> String {
    store.pgp_key(fp).unwrap().unwrap().primary_user_id.unwrap()
}

#[test]
fn a_key_is_generated_for_the_accounts_address_with_a_clean_name() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let a = new_account(&store, "ann@example.org");
    let cases: [(&str, &str, String); 5] = [
        ("ann@example.org", "Ann", "Ann <ann@example.org>".into()),
        // Upper case matches; the account's spelling is used.
        ("ANN@Example.ORG", "Ann", "Ann <ann@example.org>".into()),
        ("ann@example.org", "", "ann@example.org".into()),
        (
            "ann@example.org",
            "A<n>n\nX\0",
            "AnnX <ann@example.org>".into(),
        ),
        (
            "ann@example.org",
            &"Zoë".repeat(5_000),
            format!(
                "{} <ann@example.org>",
                "Zoë".repeat(34).chars().take(100).collect::<String>()
            ),
        ),
    ];
    let mut made = Vec::new();
    for (address, name, want) in &cases {
        let fp = pgp::generate_for_address(&store, &kw, a, address, name, NOW).unwrap();
        assert_eq!(&primary_user_id(&store, &fp), want);
        made.push(fp);
    }
    // Every call made its own key.
    made.sort();
    made.dedup();
    assert_eq!(made.len(), cases.len());
}

#[test]
fn an_address_not_the_accounts_is_refused_and_nothing_stored() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    new_account(&store, "bea@example.org");
    for address in [
        "bea@example.org",
        "ann@example.net",
        "",
        "ann@example.org>",
        "Ann <ann@example.org>",
        "ann@example.org\n",
        "ann @example.org",
    ] {
        assert!(
            matches!(
                pgp::generate_for_address(&store, &kw, a, address, "Ann", NOW),
                Err(PgpError::UnknownAddress)
            ),
            "{address:?}"
        );
    }
    assert!(store.pgp_keys().unwrap().is_empty());
    assert_eq!(kw.calls().create, 0);
}

#[test]
fn an_identity_address_is_one_of_the_accounts() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let a = new_account(&store, "ann@example.org");
    let identity = |id: &str, email: &str| StoredIdentity {
        identity_id: id.into(),
        name: "Ann".into(),
        email: email.into(),
        ..StoredIdentity::default()
    };
    assert!(store
        .apply_jmap_identities(
            a,
            &IdentityChange::Full(vec![
                identity("i1", "Ann.Alias@example.org"),
                identity("i2", "*@example.net"),
            ]),
            "s1",
        )
        .unwrap());
    let alias =
        pgp::generate_for_address(&store, &kw, a, "ann.alias@EXAMPLE.org", "Ann", NOW).unwrap();
    assert_eq!(
        primary_user_id(&store, &alias),
        "Ann <Ann.Alias@example.org>"
    );
    let wild = pgp::generate_for_address(&store, &kw, a, "sales@example.net", "", NOW).unwrap();
    assert_eq!(primary_user_id(&store, &wild), "sales@example.net");
    assert!(matches!(
        pgp::generate_for_address(&store, &kw, a, "@example.net", "", NOW),
        Err(PgpError::UnknownAddress)
    ));
}

/// Under a wildcard identity the address is the app's, so a local part that
/// hides a character, breaks the line or holds a second `@` is refused: it
/// isn't an address the person sees (#2487).
#[test]
fn a_wildcard_address_with_a_hidden_character_or_a_second_at_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    assert!(store
        .apply_jmap_identities(
            a,
            &IdentityChange::Full(vec![StoredIdentity {
                identity_id: "i1".into(),
                name: "Ann".into(),
                email: "*@example.net".into(),
                ..StoredIdentity::default()
            }]),
            "s1",
        )
        .unwrap());
    for address in [
        // Invisible characters, one per class.
        "sa\u{200b}les@example.net",
        "sales\u{e0041}@example.net",
        "sales\u{fe0f}@example.net",
        "sa\u{17b4}les@example.net",
        "\u{3164}sales@example.net",
        "sa\u{202e}les@example.net",
        // Line and paragraph separators.
        "sa\u{2028}les@example.net",
        "sales\u{2029}@example.net",
        // A second `@`.
        "sales@evil.example@example.net",
        // An `@` lookalike: fullwidth and small commercial at.
        "sales\u{ff20}evil.example@example.net",
        "sales\u{fe6b}evil.example@example.net",
    ] {
        assert!(
            matches!(
                pgp::generate_for_address(&store, &kw, a, address, "", NOW),
                Err(PgpError::UnknownAddress)
            ),
            "{address:?}"
        );
    }
    assert!(store.pgp_keys().unwrap().is_empty());
    assert_eq!(kw.calls().create, 0);
}

#[test]
fn generating_with_the_platform_key_invalidated_under_existing_keys_is_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    generate_keys(&store, &kw, a, 1);
    let before = blobs(&store);
    kw.inner.invalidate(WrapPolicy::Plain);
    kw.reset();
    assert!(matches!(
        pgp::generate_for_address(&store, &kw, a, "ann@example.org", "Ann", NOW),
        Err(PgpError::KeysUnavailable)
    ));
    assert_eq!(blobs(&store), before);
    let calls = kw.calls();
    assert_eq!((calls.create, calls.delete), (0, 0), "{calls:?}");
}

#[test]
fn importing_another_accounts_key_keeps_its_owner_and_its_protection() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let a = new_account(&store, "ann@example.org");
    let b = new_account(&store, "ben@example.org");
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    let policy_a = pgp::policy_for(&store, a).unwrap();
    pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        Some(a),
        policy_a,
        NOW,
    )
    .unwrap();
    let policy_b = pgp::policy_for(&store, b).unwrap();
    assert_eq!(policy_b, WrapPolicy::Plain);
    // From b: the public copy, then the secret backup.
    for file in ["alice.pub.asc", "alice.sec.asc"] {
        pgp::import(&store, &kw, &fixture(file), None, Some(b), policy_b, NOW).unwrap();
        let row = store.pgp_key(ALICE).unwrap().unwrap();
        assert_eq!(row.account, Some(a), "{file}");
        assert_eq!(
            policy_of(&store, ALICE),
            WrapPolicy::ScreenLock.code(),
            "{file}"
        );
    }
    // b's switch can't weaken it; a's still covers it.
    pgp::set_screen_lock(&store, &kw, b, false).unwrap();
    assert_eq!(policy_of(&store, ALICE), WrapPolicy::ScreenLock.code());
    pgp::set_screen_lock(&store, &kw, a, false).unwrap();
    assert_eq!(policy_of(&store, ALICE), WrapPolicy::Plain.code());
}

/// What a [`Racing`] key wrap runs once, on its first `wrap`.
type Hook = Box<dyn FnOnce(&MemoryKeyWrap) + Send>;

/// `MemoryKeyWrap` that runs `hook` once, on its first `wrap`: the other side of a race.
#[derive(Default)]
struct Racing {
    memory: MemoryKeyWrap,
    hook: Mutex<Option<Hook>>,
}

impl KeyWrap for Racing {
    fn key_state(&self, policy: WrapPolicy) -> Result<KeyState, WrapError> {
        self.memory.key_state(policy)
    }
    fn create_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.memory.create_key(policy)
    }
    fn delete_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.memory.delete_key(policy)
    }
    fn wrap(&self, policy: WrapPolicy, aad: &[u8], plaintext: &[u8]) -> Result<Wrapped, WrapError> {
        let hook = self.hook.lock().unwrap().take();
        if let Some(hook) = hook {
            hook(&self.memory);
        }
        self.memory.wrap(policy, aad, plaintext)
    }
    fn unwrap(
        &self,
        policy: WrapPolicy,
        aad: &[u8],
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, WrapError> {
        self.memory.unwrap(policy, aad, nonce, ciphertext)
    }
}

#[test]
fn an_import_racing_the_switch_wraps_under_the_new_setting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let store = Store::open(&path).unwrap();
    let a = new_account(&store, "ann@example.org");
    let kw = Racing::default();
    let other = path.clone();
    *kw.hook.lock().unwrap() = Some(Box::new(move |_: &MemoryKeyWrap| {
        // The switch commits (no key yet) after the import read Plain.
        let store = Store::open(&other).unwrap();
        store.set_pgp_require_screen_lock(a, true).unwrap();
    }));
    let policy = pgp::policy_for(&store, a).unwrap();
    assert_eq!(policy, WrapPolicy::Plain);
    pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        Some(a),
        policy,
        NOW,
    )
    .unwrap();
    assert_eq!(policy_of(&store, ALICE), WrapPolicy::ScreenLock.code());
}

#[test]
fn the_switch_racing_an_import_covers_the_new_key_too() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let store = Store::open(&path).unwrap();
    let a = new_account(&store, "ann@example.org");
    let kw = Racing::default();
    let mine = pgp::generate(
        &store,
        &kw.memory,
        "Ann <ann@example.org>",
        Some(a),
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let other = path.clone();
    *kw.hook.lock().unwrap() = Some(Box::new(move |memory: &MemoryKeyWrap| {
        // An import commits under Plain while the switch is re-wrapping.
        let store = Store::open(&other).unwrap();
        pgp::import(
            &store,
            memory,
            &fixture("alice.sec.asc"),
            None,
            Some(a),
            WrapPolicy::Plain,
            NOW,
        )
        .unwrap();
    }));
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    for fp in [ALICE, mine.as_str()] {
        assert_eq!(policy_of(&store, fp), WrapPolicy::ScreenLock.code(), "{fp}");
        pgp::secret_key(&store, &kw, fp).unwrap();
    }
}

#[test]
fn a_secret_cleared_during_the_rewrap_is_not_written_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let store = Store::open(&path).unwrap();
    let a = new_account(&store, "ann@example.org");
    let kw = Racing::default();
    let mine = pgp::generate(
        &store,
        &kw.memory,
        "Ann <ann@example.org>",
        Some(a),
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let other = path.clone();
    let cleared = mine.clone();
    *kw.hook.lock().unwrap() = Some(Box::new(move |_: &MemoryKeyWrap| {
        // "Remove unusable secret keys" (or a delete of the secret) commits while the switch
        // re-wraps it.
        let store = Store::open(&other).unwrap();
        assert!(store.clear_pgp_wrapped_private(&cleared).unwrap());
    }));
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    assert_eq!(store.pgp_key(&mine).unwrap().unwrap().wrapped, None);
    assert_eq!(store.pgp_require_screen_lock(a).unwrap(), Some(true));
}

#[test]
fn an_account_removed_during_the_rewrap_keeps_its_keys_blobs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let store = Store::open(&path).unwrap();
    let a = new_account(&store, "ann@example.org");
    let kw = Racing::default();
    let mine = pgp::generate(
        &store,
        &kw.memory,
        "Ann <ann@example.org>",
        Some(a),
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    let before = blobs(&store);
    let other = path.clone();
    *kw.hook.lock().unwrap() = Some(Box::new(move |_: &MemoryKeyWrap| {
        let store = Store::open(&other).unwrap();
        assert!(store.delete_account(a).unwrap());
    }));
    assert!(matches!(
        pgp::set_screen_lock(&store, &kw, a, true),
        Err(PgpError::NotFound)
    ));
    assert_eq!(blobs(&store), before);
    assert_eq!(policy_of(&store, &mine), WrapPolicy::Plain.code());
    pgp::secret_key(&store, &kw, &mine).unwrap();
}

#[test]
fn a_damaged_policy_code_is_counted_and_cleared_so_the_switch_works_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let store = Store::open(&path).unwrap();
    let kw = Counting::default();
    let a = new_account(&store, "ann@example.org");
    let keys = generate_keys(&store, &kw, a, 2);
    let raw = rusqlite::Connection::open(&path).unwrap();
    raw.execute_batch("PRAGMA ignore_check_constraints = ON")
        .unwrap();
    raw.execute(
        "UPDATE pgp_keys SET wrap_policy = 5 WHERE fingerprint = ?1",
        [&keys[1]],
    )
    .unwrap();
    drop(raw);
    assert!(matches!(
        pgp::set_screen_lock(&store, &kw, a, true),
        Err(PgpError::SecretDamaged)
    ));
    // Listed as unusable, so counted and cleared like a lost platform key's.
    assert_eq!(pgp::unusable_secret_key_count(&store, &kw).unwrap(), 1);
    assert_eq!(pgp::remove_unusable_secret_keys(&store, &kw).unwrap(), 1);
    assert_eq!(pgp::unusable_secret_key_count(&store, &kw).unwrap(), 0);
    let row = store.pgp_key(&keys[1]).unwrap().unwrap();
    assert_eq!(row.wrapped, None);
    // The good key keeps its secret, and the switch works again.
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    assert_eq!(policy_of(&store, &keys[0]), WrapPolicy::ScreenLock.code());
}

#[test]
fn a_public_import_never_adopts_a_secret_key_left_with_no_account() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let gone = new_account(&store, "ann@example.org");
    let b = new_account(&store, "ben@example.org");
    pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        Some(gone),
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    assert!(store.delete_account(gone).unwrap());
    pgp::set_screen_lock(&store, &kw, b, true).unwrap();
    // b requires the screen lock; the orphan's secret is under Plain. A public copy from b must not
    // make b its owner while the secret stays under the weaker policy.
    pgp::import(
        &store,
        &kw,
        &fixture("alice.pub.asc"),
        None,
        Some(b),
        WrapPolicy::ScreenLock,
        NOW,
    )
    .unwrap();
    let row = store.pgp_key(ALICE).unwrap().unwrap();
    assert_eq!(row.account, None);
    assert_eq!(policy_of(&store, ALICE), WrapPolicy::Plain.code());
    pgp::secret_key(&store, &kw, ALICE).unwrap();
    // The secret backup from b does adopt it, wrapped under b's setting.
    pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        Some(b),
        WrapPolicy::ScreenLock,
        NOW,
    )
    .unwrap();
    let row = store.pgp_key(ALICE).unwrap().unwrap();
    assert_eq!(row.account, Some(b));
    assert_eq!(policy_of(&store, ALICE), WrapPolicy::ScreenLock.code());
}

#[test]
fn a_public_import_adopts_a_key_with_no_account_and_no_secret() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let b = new_account(&store, "ben@example.org");
    let pub_key = fixture("alice.pub.asc");
    pgp::import(&store, &kw, &pub_key, None, None, WrapPolicy::Plain, NOW).unwrap();
    pgp::import(&store, &kw, &pub_key, None, Some(b), WrapPolicy::Plain, NOW).unwrap();
    assert_eq!(store.pgp_key(ALICE).unwrap().unwrap().account, Some(b));
}

#[test]
fn a_secret_imported_for_an_account_takes_a_key_another_holds_public_only() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    let a = new_account(&store, "ann@example.org");
    let b = new_account(&store, "ben@example.org");
    // a (screen lock off) has only the public copy.
    pgp::import(
        &store,
        &kw,
        &fixture("alice.pub.asc"),
        None,
        Some(a),
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();
    pgp::set_screen_lock(&store, &kw, b, true).unwrap();
    // The secret imported from b is b's, under b's setting, not a's weaker one.
    pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        Some(b),
        WrapPolicy::ScreenLock,
        NOW,
    )
    .unwrap();
    let row = store.pgp_key(ALICE).unwrap().unwrap();
    assert_eq!(row.account, Some(b));
    assert_eq!(policy_of(&store, ALICE), WrapPolicy::ScreenLock.code());
    // So b's switch covers it, and a's doesn't touch it.
    pgp::set_screen_lock(&store, &kw, a, true).unwrap();
    pgp::set_screen_lock(&store, &kw, a, false).unwrap();
    assert_eq!(policy_of(&store, ALICE), WrapPolicy::ScreenLock.code());
    pgp::set_screen_lock(&store, &kw, b, false).unwrap();
    assert_eq!(policy_of(&store, ALICE), WrapPolicy::Plain.code());
}

#[test]
fn a_secret_whose_importing_account_is_removed_meanwhile_is_not_stored_for_another() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let store = Store::open(&path).unwrap();
    let kw = Racing::default();
    let a = new_account(&store, "ann@example.org");
    let b = new_account(&store, "ben@example.org");
    // a requires the screen lock and holds the key public-only; b doesn't.
    pgp::set_screen_lock(&store, &kw.memory, a, true).unwrap();
    pgp::import(
        &store,
        &kw.memory,
        &fixture("alice.pub.asc"),
        None,
        Some(a),
        WrapPolicy::ScreenLock,
        NOW,
    )
    .unwrap();
    let other = path.clone();
    *kw.hook.lock().unwrap() = Some(Box::new(move |_: &MemoryKeyWrap| {
        // b is removed after its secret was wrapped Plain, before the write.
        let store = Store::open(&other).unwrap();
        assert!(store.delete_account(b).unwrap());
    }));
    let imported = pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        Some(b),
        WrapPolicy::Plain,
        NOW,
    );
    assert!(imported.is_err(), "{imported:?}");
    let row = store.pgp_key(ALICE).unwrap().unwrap();
    assert_eq!(row.account, Some(a));
    assert_eq!(row.wrapped, None);
}

/// `MemoryKeyWrap` that runs `hook` once, on its first `key_state`: a write landing while the
/// removal judges the rows.
#[derive(Default)]
struct RacingState {
    memory: MemoryKeyWrap,
    hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl KeyWrap for RacingState {
    fn key_state(&self, policy: WrapPolicy) -> Result<KeyState, WrapError> {
        let hook = self.hook.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        self.memory.key_state(policy)
    }
    fn create_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.memory.create_key(policy)
    }
    fn delete_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.memory.delete_key(policy)
    }
    fn wrap(&self, policy: WrapPolicy, aad: &[u8], plaintext: &[u8]) -> Result<Wrapped, WrapError> {
        self.memory.wrap(policy, aad, plaintext)
    }
    fn unwrap(
        &self,
        policy: WrapPolicy,
        aad: &[u8],
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, WrapError> {
        self.memory.unwrap(policy, aad, nonce, ciphertext)
    }
}

#[test]
fn a_secret_stored_again_while_the_removal_judges_it_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("m.db");
    let store = Store::open(&path).unwrap();
    let kw = RacingState::default();
    let a = new_account(&store, "ann@example.org");
    let key = generate_keys(&store, &kw, a, 1).remove(0);
    kw.memory.remove_key(WrapPolicy::Plain);
    // Another connection stores a fresh blob under the screen lock after the rows were read.
    let fresh = WrappedPrivate {
        ciphertext: vec![7; 48],
        nonce: vec![9; 12],
        policy: WrapPolicy::ScreenLock.code(),
    };
    let (other, blob, fp) = (path.clone(), fresh.clone(), key.clone());
    *kw.hook.lock().unwrap() = Some(Box::new(move || {
        let other = Store::open(&other).unwrap();
        assert!(other.set_pgp_wrapped_private(&fp, &blob).unwrap());
    }));
    assert_eq!(pgp::remove_unusable_secret_keys(&store, &kw).unwrap(), 0);
    assert_eq!(store.pgp_key(&key).unwrap().unwrap().wrapped, Some(fresh));
}
