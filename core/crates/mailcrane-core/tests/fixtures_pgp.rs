//! "Load test OpenPGP keys" (#1666): the debug-only import of the test keys in
//! `tests/fixtures/pgp`. Built only with the `fixtures` feature.
#![cfg(feature = "fixtures")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use mailcrane_core::fixtures::{import_test_pgp_keys, FixtureFile, TestKeysError, TEST_PGP_KEYS};
use mailcrane_core::pgp::{self, CannotDecrypt, Encryption, PgpError, Signature};
use mailcrane_core::secret_at_rest::{KeyState, KeyWrap, WrapError, WrapPolicy, Wrapped};
use mailcrane_store::Store;
use mailcrane_testkit::key_wrap::MemoryKeyWrap;

const NOW: i64 = 1_790_000_000;

fn file(path: &str, bytes: &[u8]) -> FixtureFile {
    FixtureFile {
        path: path.into(),
        bytes: bytes.to_vec(),
    }
}

/// Every file under `tests/fixtures`, with paths relative to it.
fn repository_fixtures() -> Vec<FixtureFile> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<FixtureFile>) {
        for entry in std::fs::read_dir(dir).expect("dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .expect("rel")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push(file(&rel, &std::fs::read(&path).expect("read")));
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures");
    let mut files = Vec::new();
    walk(&root, &root, &mut files);
    files
}

fn pgp_fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tests/fixtures/pgp")
        .join(name);
    std::fs::read(path).expect("pgp fixture")
}

/// A fingerprint from `fingerprints.txt`, which GnuPG wrote (the oracle).
fn gnupg_fingerprint(who: &str) -> String {
    String::from_utf8(pgp_fixture("fingerprints.txt"))
        .expect("utf-8")
        .lines()
        .find_map(|l| l.strip_prefix(who)?.strip_prefix(' ').map(str::to_owned))
        .expect("listed")
}

fn test_key_files() -> Vec<FixtureFile> {
    TEST_PGP_KEYS
        .iter()
        .map(|p| file(p, &pgp_fixture(p.trim_start_matches("pgp/"))))
        .collect()
}

#[test]
fn test_keys_import_alice_secret_and_bob_public_once() {
    let store = Store::open_in_memory().expect("store");
    let kw = MemoryKeyWrap::new();
    // Every repository fixture is handed over, the impostor's and the protected keys among them:
    // only the allowlisted two are read.
    let mut files = repository_fixtures();
    files.retain(|f| !TEST_PGP_KEYS.contains(&f.path.as_str()));
    files.extend(test_key_files());
    let mut first =
        import_test_pgp_keys(&store, &kw, &files, WrapPolicy::Plain, NOW).expect("import");
    first.sort();
    let mut expected = vec![gnupg_fingerprint("alice"), gnupg_fingerprint("bob")];
    expected.sort();
    assert_eq!(first, expected);
    let mut second =
        import_test_pgp_keys(&store, &kw, &files, WrapPolicy::Plain, NOW + 60).expect("again");
    second.sort();
    assert_eq!(second, expected, "a second run adds nothing");
    let rows = store.pgp_keys().expect("keys");
    assert_eq!(rows.len(), 2, "no duplicate, no other key: {rows:?}");
    for row in &rows {
        assert_eq!(row.account, None, "tied to no account");
        let is_alice = row.fingerprint == gnupg_fingerprint("alice");
        assert_eq!(row.wrapped.is_some(), is_alice, "only alice has a secret");
    }
    // Alice's secret is stored wrapped, and unwraps to her key.
    let alice = pgp::secret_key(&store, &kw, &gnupg_fingerprint("alice")).expect("secret");
    assert_eq!(alice.info().fingerprint, gnupg_fingerprint("alice"));
    // ... and the blob isn't the key in the clear: unwrapping with another key wrap fails.
    let other = MemoryKeyWrap::new();
    assert!(pgp::secret_key(&store, &other, &gnupg_fingerprint("alice")).is_err());
}

#[test]
fn test_keys_open_the_pgp_fixtures_as_the_readme_says() {
    let store = Store::open_in_memory().expect("store");
    let kw = MemoryKeyWrap::new();
    import_test_pgp_keys(&store, &kw, &test_key_files(), WrapPolicy::Plain, NOW).expect("import");
    let from = "alice@example.org";
    let open = |name: &str| {
        pgp::open_stored(&store, &kw, &pgp_fixture(name), from)
            .expect("open")
            .expect("protected")
    };
    let encrypted = open("encrypted.eml");
    assert_eq!(encrypted.status.encryption, Encryption::Decrypted);
    assert_eq!(
        encrypted.content.expect("content").bytes.as_slice(),
        pgp_fixture("encrypted.inner.eml").as_slice()
    );
    assert_eq!(
        open("encrypted-other-key.eml").status.encryption,
        Encryption::CannotDecrypt(CannotDecrypt::NoSecretKey)
    );
    match open("signed.eml").status.signature {
        Signature::Valid { fingerprint, .. } => {
            assert_eq!(fingerprint, gnupg_fingerprint("alice"));
        }
        other => panic!("signed.eml: {other:?}"),
    }
    assert!(matches!(
        open("signed-by-impostor.eml").status.signature,
        Signature::UnknownKey { .. }
    ));
}

#[test]
fn test_keys_need_every_file_and_store_nothing_without_one() {
    let store = Store::open_in_memory().expect("store");
    let kw = MemoryKeyWrap::new();
    let mut files = test_key_files();
    files.retain(|f| f.path != "pgp/bob-rsa.pub.asc");
    assert!(matches!(
        import_test_pgp_keys(&store, &kw, &files, WrapPolicy::Plain, NOW),
        Err(TestKeysError::Missing("pgp/bob-rsa.pub.asc"))
    ));
    assert!(store.pgp_keys().expect("keys").is_empty());
    // Before "Load test mail": the keys load all the same, and no account is made.
    import_test_pgp_keys(&store, &kw, &test_key_files(), WrapPolicy::Plain, NOW).expect("import");
    assert!(store.list_accounts().expect("accounts").is_empty());
}

#[test]
fn test_keys_still_refuse_a_real_address() {
    use ::pgp::composed::{Deserializable, SignedPublicKey};
    use ::pgp::ser::Serialize;
    use ::pgp::types::{PacketHeaderVersion, SignedUser};
    if !cfg!(debug_assertions) {
        return;
    }
    // Alice's slot holding a key with a user id on a real domain (a file swapped in the assets).
    let mut key = SignedPublicKey::from_bytes(std::io::Cursor::new(pgp_fixture("alice.pub.gpg")))
        .expect("key");
    let id =
        ::pgp::packet::UserId::from_str(PacketHeaderVersion::New, "Someone <someone@gmail.com>")
            .expect("id");
    let signature = key.details.users[0].signatures[0].clone();
    key.details.users.push(SignedUser::new(id, vec![signature]));
    let armored = mailcrane_pgp::public_armored(&key.to_bytes().expect("bytes")).expect("armor");
    let mut files = test_key_files();
    for f in &mut files {
        if f.path == "pgp/alice.sec.asc" {
            f.bytes = armored.clone().into_bytes();
        }
    }
    let store = Store::open_in_memory().expect("store");
    let kw = MemoryKeyWrap::new();
    assert!(matches!(
        import_test_pgp_keys(&store, &kw, &files, WrapPolicy::Plain, NOW),
        Err(TestKeysError::Import(PgpError::NotATestKey))
    ));
    assert!(store.pgp_keys().expect("keys").is_empty(), "nothing stored");
}

/// A key wrap that refuses every call, as on a locked device.
struct Refusing;

impl KeyWrap for Refusing {
    fn key_state(&self, _: WrapPolicy) -> Result<KeyState, WrapError> {
        Err(WrapError::AuthenticationRequired)
    }
    fn create_key(&self, _: WrapPolicy) -> Result<(), WrapError> {
        Err(WrapError::AuthenticationRequired)
    }
    fn delete_key(&self, _: WrapPolicy) -> Result<(), WrapError> {
        Err(WrapError::AuthenticationRequired)
    }
    fn wrap(&self, _: WrapPolicy, _: &[u8], _: &[u8]) -> Result<Wrapped, WrapError> {
        Err(WrapError::AuthenticationRequired)
    }
    fn unwrap(
        &self,
        _: WrapPolicy,
        _: &[u8],
        _: &[u8],
        _: &[u8],
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, WrapError> {
        Err(WrapError::AuthenticationRequired)
    }
}

#[test]
fn test_keys_store_nothing_when_the_key_wrap_refuses() {
    let store = Store::open_in_memory().expect("store");
    assert!(matches!(
        import_test_pgp_keys(&store, &Refusing, &test_key_files(), WrapPolicy::Plain, NOW),
        Err(TestKeysError::Import(_))
    ));
    assert!(
        store.pgp_keys().expect("keys").is_empty(),
        "nothing half-stored"
    );
}

/// #1666 review: a bad file in bob's slot must not leave alice's secret key stored.
#[test]
fn test_keys_store_nothing_when_a_later_file_is_bad() {
    let store = Store::open_in_memory().expect("store");
    let kw = MemoryKeyWrap::new();
    let mut files = test_key_files();
    for f in &mut files {
        if f.path == "pgp/bob-rsa.pub.asc" {
            f.bytes = b"-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nnot a key\n".to_vec();
        }
    }
    assert!(matches!(
        import_test_pgp_keys(&store, &kw, &files, WrapPolicy::Plain, NOW),
        Err(TestKeysError::Import(_))
    ));
    assert!(pgp::list(&store).expect("list").is_empty());
}
