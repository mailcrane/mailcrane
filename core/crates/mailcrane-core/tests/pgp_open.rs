//! Opening OpenPGP-protected messages when they're read (#526): every fixture in
//! `tests/fixtures/pgp/README.md`'s table, the sender binding, and the stored keys.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use mailcrane_core::pgp::{
    self, open_protected, Binding, CannotDecrypt, Content, ContentKind, Coverage, CryptoStatus,
    Encryption, Opened, PublicKey, Recipients, Scheme, Secrets, Signature,
};
use mailcrane_core::secret_at_rest::{KeyState, KeyWrap, WrapError, WrapPolicy, Wrapped};
use mailcrane_mime::protected::{self, Protection};
use mailcrane_pgp::{RecipientId, SecretKeyMaterial};
use mailcrane_store::Store;
use mailcrane_testkit::MemoryKeyWrap;
use zeroize::Zeroizing;

const NOW: i64 = 1_800_000_000;
const ALICE: &str = "7C6021C9856002955781935A0392472B7828E123";
const FROM: &str = "alice@example.org";

fn fixture(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../tests/fixtures/pgp/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn public(name: &str) -> Vec<u8> {
    let keys = mailcrane_pgp::parse_keys(&fixture(name)).unwrap();
    keys.first().unwrap().public_key_bytes().unwrap()
}

fn alice_secret() -> SecretKeyMaterial {
    let key = mailcrane_pgp::parse_keys(&fixture("alice.sec.asc"))
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    mailcrane_pgp::unlock(key, None).unwrap()
}

/// Opens `name` as alice, with her key on file and `others` known but not on file.
fn open_as_alice(name: &str, from: &str, others: &[&[u8]]) -> Option<Opened> {
    let alice = public("alice.pub.asc");
    let mut keys = vec![PublicKey {
        key: &alice,
        on_file: true,
    }];
    keys.extend(others.iter().map(|key| PublicKey {
        key,
        on_file: false,
    }));
    let mut secrets = |_: &Recipients| Secrets {
        keys: vec![alice_secret()],
        missing: None,
    };
    open_protected(&fixture(name), from, &keys, &mut secrets)
}

fn valid_on_file() -> Signature {
    Signature::Valid {
        fingerprint: ALICE.into(),
        binding: Binding::OnFileForSender,
    }
}

fn status(encryption: Encryption, signature: Signature, coverage: Coverage) -> CryptoStatus {
    // Every OpenPGP status says so, with no S/MIME detail (#667, path table).
    CryptoStatus {
        encryption,
        signature,
        coverage,
        scheme: Scheme::OpenPgp,
        smime: None,
    }
}

/// The signed entity of a `multipart/signed`, as [`protected::protection`] finds it.
fn signed_part(raw: &[u8]) -> Vec<u8> {
    match protected::protection(raw).unwrap() {
        Protection::Signed(s) => s.signed,
        other => panic!("not signed: {other:?}"),
    }
}

/// What the content must be, byte for byte.
enum Shows {
    Nothing,
    Entity(Vec<u8>),
    Text(Vec<u8>),
    /// Some content of this kind, checked elsewhere.
    Any(ContentKind),
}

fn check(name: &str, opened: &Opened, shows: &Shows) {
    let content: Option<&Content> = opened.content.as_ref();
    match (shows, content) {
        (Shows::Nothing, None) => {}
        (Shows::Entity(want), Some(c)) => {
            assert_eq!(c.kind, ContentKind::Entity, "{name}");
            assert!(
                c.bytes.as_slice() == want.as_slice(),
                "{name}: content differs"
            );
        }
        (Shows::Text(want), Some(c)) => {
            assert_eq!(c.kind, ContentKind::Text, "{name}");
            assert!(
                c.bytes.as_slice() == want.as_slice(),
                "{name}: text differs"
            );
        }
        (Shows::Any(kind), Some(c)) => {
            assert_eq!(c.kind, *kind, "{name}");
            assert!(!c.bytes.is_empty(), "{name}");
        }
        (_, got) => panic!("{name}: content {got:?}"),
    }
}

/// README.md's status table: every fixture, with alice's keys, From alice.
#[test]
fn every_fixture_gets_its_status() {
    use Coverage::{Partial, Whole};
    use Encryption::{CannotDecrypt as Cannot, Decrypted};
    let inner_text = fixture("inline-encrypted.inner.txt");
    let protected_rows: Vec<(&str, CryptoStatus, Shows)> = vec![
        (
            "encrypted.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Entity(fixture("encrypted.inner.eml")),
        ),
        (
            "encrypted-html-cid.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Entity(fixture("encrypted-html-cid.inner.eml")),
        ),
        (
            "encrypted-html-view.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Entity(fixture("encrypted-html-view.inner.eml")),
        ),
        (
            "encrypted-other-key.eml",
            status(Cannot(CannotDecrypt::NoSecretKey), Signature::None, Whole),
            Shows::Nothing,
        ),
        (
            "encrypted-bomb.eml",
            status(Cannot(CannotDecrypt::OverLimit), Signature::None, Whole),
            Shows::Nothing,
        ),
        (
            "encrypted-no-mdc.eml",
            status(
                Cannot(CannotDecrypt::NotIntegrityProtected),
                Signature::None,
                Whole,
            ),
            Shows::Nothing,
        ),
        (
            "signed-encrypted-combined.eml",
            status(Decrypted, valid_on_file(), Whole),
            Shows::Entity(fixture("signed-encrypted-combined.inner.eml")),
        ),
        (
            "signed-then-encrypted.eml",
            status(Decrypted, valid_on_file(), Whole),
            Shows::Entity(signed_part(&fixture("signed-then-encrypted.inner.eml"))),
        ),
        (
            "encrypted-in-mixed-sole.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Any(ContentKind::Entity),
        ),
        (
            "encrypted-bad-version.eml",
            status(Cannot(CannotDecrypt::Malformed), Signature::None, Whole),
            Shows::Nothing,
        ),
        (
            "encrypted-swapped.eml",
            status(Cannot(CannotDecrypt::Malformed), Signature::None, Whole),
            Shows::Nothing,
        ),
        (
            "signed.eml",
            status(Encryption::None, valid_on_file(), Whole),
            Shows::Entity(signed_part(&fixture("signed.eml"))),
        ),
        (
            "signed-with-footer.eml",
            status(Encryption::None, valid_on_file(), Partial),
            Shows::Entity(signed_part(&fixture("signed-with-footer.eml"))),
        ),
        (
            "signed-lf.eml",
            status(Encryption::None, valid_on_file(), Whole),
            Shows::Any(ContentKind::Entity),
        ),
        (
            "signed-trailing-space.eml",
            status(Encryption::None, valid_on_file(), Whole),
            Shows::Any(ContentKind::Entity),
        ),
        (
            "signed-trailing-space-stripped.eml",
            status(
                Encryption::None,
                Signature::Bad {
                    fingerprint: ALICE.into(),
                },
                Whole,
            ),
            Shows::Any(ContentKind::Entity),
        ),
        (
            "signed-micalg-mismatch.eml",
            status(Encryption::None, valid_on_file(), Whole),
            Shows::Any(ContentKind::Entity),
        ),
        (
            "signed-changed.eml",
            status(
                Encryption::None,
                Signature::Bad {
                    fingerprint: ALICE.into(),
                },
                Whole,
            ),
            Shows::Any(ContentKind::Entity),
        ),
        (
            "inline-encrypted.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Text(inner_text.clone()),
        ),
        (
            "inline-bom-encrypted.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Text(inner_text),
        ),
        (
            "inline-signed.eml",
            status(Encryption::None, valid_on_file(), Whole),
            Shows::Any(ContentKind::Text),
        ),
        (
            "inline-signed-partial.eml",
            status(Encryption::None, valid_on_file(), Partial),
            Shows::Any(ContentKind::Text),
        ),
        (
            "inline-quoted-then-signed.eml",
            status(Encryption::None, valid_on_file(), Partial),
            Shows::Any(ContentKind::Text),
        ),
        (
            "inline-cut-off-then-signed.eml",
            status(Encryption::None, valid_on_file(), Partial),
            Shows::Any(ContentKind::Text),
        ),
        // Alice's signature was on the ciphertext inside, not on what it decrypts to.
        (
            "encrypted-in-signed-encrypted.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Entity(fixture("encrypted.inner.eml")),
        ),
        // Shown whole; the signed part beside the HTML doesn't vouch for it.
        (
            "partial-signed-in-encrypted.eml",
            status(Decrypted, Signature::None, Whole),
            Shows::Entity(fixture("partial-signed-in-encrypted.inner.eml")),
        ),
        // Alice's signature on the whole stands over an unknown key's inside.
        (
            "combined-around-unknown-signed.eml",
            status(Decrypted, valid_on_file(), Whole),
            Shows::Entity(signed_part(&fixture(
                "combined-around-unknown-signed.inner.eml",
            ))),
        ),
        // Signed only, or stored only (#1428): read without decrypting, its text shown.
        (
            "inline-signed-only.eml",
            status(Encryption::None, valid_on_file(), Whole),
            Shows::Text(SIGNED_ONLY_TEXT.to_vec()),
        ),
        (
            "inline-stored-only.eml",
            status(Encryption::None, Signature::None, Whole),
            Shows::Text(message("stored.txt")),
        ),
    ];
    for (name, want, shows) in &protected_rows {
        let opened = open_as_alice(name, FROM, &[]).unwrap_or_else(|| panic!("{name}: not opened"));
        assert_eq!(&opened.status, want, "{name}");
        check(name, &opened, shows);
    }
    // Not the message's own protection, or no signature to check: shown as a plain message.
    let plain = [
        "encrypted-in-mixed-efail.eml",
        "forwarded-ciphertext.eml",
        "signed-wrong-protocol.eml",
        "signed-no-signature.eml",
        "inline-encrypted-partial.eml",
        "inline-encrypted-html-related.eml",
    ];
    for name in plain {
        assert!(open_as_alice(name, FROM, &[]).is_none(), "{name}");
    }
    // Checked in its own test.
    let elsewhere = ["signed-by-impostor.eml"];
    // A new fixture needs a row.
    let dir = format!("{}/../../../tests/fixtures/pgp", env!("CARGO_MANIFEST_DIR"));
    for entry in std::fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if name.ends_with(".eml") && !name.contains(".inner.") {
            assert!(
                protected_rows.iter().any(|(n, _, _)| *n == name)
                    || plain.contains(&name.as_str())
                    || elsewhere.contains(&name.as_str()),
                "{name} has no row"
            );
        }
    }
}

/// The signed impostor message, by a key with alice's user id that isn't on file, while hers is:
/// it checks, but it's never the sender's (spec amendment).
#[test]
fn a_key_claiming_the_senders_address_is_not_the_senders() {
    let mallory = public("mallory-claims-alice.pub.asc");
    let unknown = open_as_alice("signed-by-impostor.eml", FROM, &[]).unwrap();
    assert!(
        matches!(
            unknown.status.signature,
            Signature::UnknownKey { key_id: Some(_) }
        ),
        "{:?}",
        unknown.status
    );
    let opened = open_as_alice("signed-by-impostor.eml", FROM, &[&mallory]).unwrap();
    match opened.status.signature {
        Signature::Valid {
            fingerprint,
            binding,
        } => {
            assert_ne!(fingerprint, ALICE);
            assert_eq!(binding, Binding::NotOnFileForSender);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_valid_signature_from_someone_else_is_not_the_senders() {
    for from in ["bob@example.org", "", "Alice Example"] {
        let opened = open_as_alice("signed.eml", from, &[]).unwrap();
        assert_eq!(
            opened.status.signature,
            Signature::Valid {
                fingerprint: ALICE.into(),
                binding: Binding::NotOnFileForSender,
            },
            "{from:?}"
        );
    }
    // The address compares without case or surrounding space.
    let opened = open_as_alice("signed.eml", " Alice@EXAMPLE.org ", &[]).unwrap();
    assert_eq!(opened.status.signature, valid_on_file());
}

/// Signed messages never ask for the secret keys (no screen-lock prompt); encrypted ones ask once.
#[test]
fn secret_keys_are_asked_for_only_to_decrypt() {
    let alice = public("alice.pub.asc");
    let keys = [PublicKey {
        key: &alice,
        on_file: true,
    }];
    let asked = Cell::new(0);
    let mut secrets = |_: &Recipients| {
        asked.set(asked.get() + 1);
        Secrets {
            keys: vec![alice_secret()],
            missing: None,
        }
    };
    open_protected(&fixture("signed.eml"), FROM, &keys, &mut secrets).unwrap();
    open_protected(&fixture("inline-signed.eml"), FROM, &keys, &mut secrets).unwrap();
    // A PGP MESSAGE block that's only signed, or that isn't OpenPGP at all.
    let only_signed = open_protected(
        &fixture("inline-signed-only.eml"),
        FROM,
        &keys,
        &mut secrets,
    )
    .unwrap();
    assert_eq!(only_signed.status.encryption, Encryption::None);
    let garbage = open_protected(GARBAGE_BLOCK, FROM, &keys, &mut secrets).unwrap();
    assert_eq!(
        garbage.status.encryption,
        Encryption::CannotDecrypt(CannotDecrypt::Malformed)
    );
    assert_eq!(asked.get(), 0);
    open_protected(
        &fixture("signed-then-encrypted.eml"),
        FROM,
        &keys,
        &mut secrets,
    )
    .unwrap();
    assert_eq!(asked.get(), 1);
}

const GARBAGE_BLOCK: &[u8] = b"From: alice@example.org\r\nContent-Type: text/plain\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n\r\nbm90IG9wZW5wZ3A=\r\n-----END PGP MESSAGE-----\r\n";

/// A cleartext-signed text whose signature can't be read isn't encrypted: its text is still shown.
#[test]
fn an_unreadable_cleartext_signature_keeps_the_text() {
    let raw = b"From: alice@example.org\r\nContent-Type: text/plain\r\n\r\n-----BEGIN PGP SIGNED MESSAGE-----\r\nHash: SHA256\r\n\r\nStill readable.\r\n-----BEGIN PGP SIGNATURE-----\r\n\r\nbm90IGEgc2lnbmF0dXJl\r\n-----END PGP SIGNATURE-----\r\n";
    let alice = public("alice.pub.asc");
    let keys = [PublicKey {
        key: &alice,
        on_file: true,
    }];
    let mut secrets = |_: &Recipients| -> Secrets { panic!("nothing to decrypt") };
    let opened = open_protected(raw, FROM, &keys, &mut secrets).unwrap();
    assert_eq!(
        opened.status,
        status(Encryption::None, Signature::Unreadable, Coverage::Whole)
    );
    let content = opened.content.unwrap();
    assert_eq!(content.kind, ContentKind::Text);
    assert!(content
        .bytes
        .windows(b"Still readable.".len())
        .any(|w| w == b"Still readable."));
}

/// Tricky input 9: the platform key is gone. Encrypted mail says so; signatures still check.
#[test]
fn unavailable_keys_still_verify_signatures() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = MemoryKeyWrap::new();
    pgp::import(
        &store,
        &kw,
        &fixture("alice.sec.asc"),
        None,
        None,
        WrapPolicy::Plain,
        NOW,
    )
    .unwrap();

    let opened = pgp::open_stored(&store, &kw, &fixture("encrypted.eml"), FROM)
        .unwrap()
        .unwrap();
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
    check(
        "encrypted.eml",
        &opened,
        &Shows::Entity(fixture("encrypted.inner.eml")),
    );

    kw.remove_key(WrapPolicy::Plain);
    let opened = pgp::open_stored(&store, &kw, &fixture("encrypted.eml"), FROM)
        .unwrap()
        .unwrap();
    assert_eq!(
        opened.status.encryption,
        Encryption::CannotDecrypt(CannotDecrypt::KeysUnavailable)
    );
    assert!(opened.content.is_none());
    let opened = pgp::open_stored(&store, &kw, &fixture("signed.eml"), FROM)
        .unwrap()
        .unwrap();
    assert_eq!(opened.status.signature, valid_on_file());
    // A message encrypted to someone else names none of the user's keys, so none is unwrapped
    // (#1433): it says it's for others, whether or not the keys could be unlocked.
    let opened = pgp::open_stored(&store, &kw, &fixture("encrypted-other-key.eml"), FROM)
        .unwrap()
        .unwrap();
    assert_eq!(
        opened.status.encryption,
        Encryption::CannotDecrypt(CannotDecrypt::NoSecretKey)
    );
}

/// The decryption-oracle rule (spec amendment): an attacker wraps someone's old ciphertext in a
/// message of their own, beside their own text or inside a forward. It isn't opened, and the
/// secret keys aren't even asked for.
#[test]
fn wrapped_old_ciphertext_is_not_decrypted() {
    let alice = public("alice.pub.asc");
    let keys = [PublicKey {
        key: &alice,
        on_file: true,
    }];
    let asked = Cell::new(false);
    let mut secrets = |_: &Recipients| {
        asked.set(true);
        Secrets {
            keys: vec![alice_secret()],
            missing: None,
        }
    };
    for name in ["encrypted-in-mixed-efail.eml", "forwarded-ciphertext.eml"] {
        assert!(open_protected(&fixture(name), FROM, &keys, &mut secrets).is_none());
    }
    assert!(!asked.get());
}

#[test]
fn a_message_that_is_not_protected_is_left_alone() {
    let mut secrets = |_: &Recipients| -> Secrets { panic!("asked for secrets") };
    for raw in [
        &b"From: a@example.org\r\nSubject: hi\r\n\r\nhello\r\n"[..],
        b"",
        b"\xff\xfe not mail",
    ] {
        assert!(open_protected(raw, FROM, &[], &mut secrets).is_none());
    }
}

/// `armored` as the encrypted part of an RFC 3156 `multipart/encrypted` message.
fn pgp_mime(armored: &[u8]) -> Vec<u8> {
    let mut raw = b"From: Alice Example <alice@example.org>\r\n\
To: Alice Example <alice@example.org>\r\n\
Subject: protected\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"b1\"\r\n\
\r\n\
--b1\r\n\
Content-Type: application/pgp-encrypted\r\n\
\r\n\
Version: 1\r\n\
\r\n\
--b1\r\n\
Content-Type: application/octet-stream; name=\"encrypted.asc\"\r\n\
\r\n"
        .to_vec();
    raw.extend_from_slice(armored);
    raw.extend_from_slice(b"\r\n--b1--\r\n");
    raw
}

/// `armored` as the whole text/plain body (inline PGP).
fn inline(armored: &[u8]) -> Vec<u8> {
    let mut raw = b"From: Alice Example <alice@example.org>\r\n\
To: Alice Example <alice@example.org>\r\n\
Subject: protected\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n"
        .to_vec();
    raw.extend_from_slice(armored);
    raw
}

fn message(name: &str) -> Vec<u8> {
    fixture(&format!("messages/{name}"))
}

/// A key wrap that counts unwraps (each one can raise the screen-lock prompt).
#[derive(Default)]
struct CountingKeyWrap {
    inner: MemoryKeyWrap,
    unwraps: AtomicUsize,
}

impl CountingKeyWrap {
    fn unwraps(&self) -> usize {
        self.unwraps.load(Ordering::SeqCst)
    }
}

impl KeyWrap for CountingKeyWrap {
    fn key_state(&self, policy: WrapPolicy) -> Result<KeyState, WrapError> {
        self.inner.key_state(policy)
    }
    fn create_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.inner.create_key(policy)
    }
    fn delete_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.inner.delete_key(policy)
    }
    fn wrap(&self, policy: WrapPolicy, aad: &[u8], plaintext: &[u8]) -> Result<Wrapped, WrapError> {
        self.inner.wrap(policy, aad, plaintext)
    }
    fn unwrap(
        &self,
        policy: WrapPolicy,
        aad: &[u8],
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, WrapError> {
        self.unwraps.fetch_add(1, Ordering::SeqCst);
        self.inner.unwrap(policy, aad, nonce, ciphertext)
    }
}

/// A store with these secret keys on file (fixture paths), and a key wrap that counts unwraps.
fn store_with(secret_keys: &[&str]) -> (tempfile::TempDir, Store, CountingKeyWrap) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("m.db")).unwrap();
    let kw = CountingKeyWrap::default();
    for name in secret_keys {
        pgp::import(
            &store,
            &kw,
            &fixture(name),
            None,
            None,
            WrapPolicy::Plain,
            NOW,
        )
        .unwrap();
    }
    assert_eq!(kw.unwraps(), 0, "importing unwraps nothing");
    (dir, store, kw)
}

const HEIDI_SEC: &str = "messages/heidi.sec.asc";
const IVAN_SEC: &str = "messages/ivan-expired-subkey.sec.asc";

/// The entity every `make-recipients.sh` and `make-passphrase.sh` message holds says this.
fn shows_secret(opened: &Opened, text: &[u8]) -> bool {
    opened
        .content
        .as_ref()
        .is_some_and(|c| c.bytes.windows(text.len()).any(|w| w == text))
}

/// #1429: a message encrypted only with a password never asks for the secret keys, through
/// PGP/MIME or inline, and says why it can't be opened.
#[test]
fn a_password_only_message_never_asks_for_keys() {
    let alice = public("alice.pub.asc");
    let keys = [PublicKey {
        key: &alice,
        on_file: true,
    }];
    let armored = message("symmetric-only.asc");
    for (how, raw) in [
        ("PGP/MIME", pgp_mime(&armored)),
        ("inline", inline(&armored)),
    ] {
        let mut secrets = |_: &Recipients| -> Secrets { panic!("{how}: asked for secrets") };
        let opened = open_protected(&raw, FROM, &keys, &mut secrets).unwrap();
        assert_eq!(
            opened.status.encryption,
            Encryption::CannotDecrypt(CannotDecrypt::PassphraseOnly),
            "{how}"
        );
        assert_eq!(opened.status.signature, Signature::None, "{how}");
        assert!(opened.content.is_none(), "{how}");
    }
}

/// #1429 through the stored keys: nothing is unwrapped.
#[test]
fn a_password_only_message_unwraps_nothing() {
    let (_dir, store, kw) = store_with(&["alice.sec.asc"]);
    let opened = pgp::open_stored(&store, &kw, &pgp_mime(&message("symmetric-only.asc")), FROM)
        .unwrap()
        .unwrap();
    assert_eq!(
        opened.status.encryption,
        Encryption::CannotDecrypt(CannotDecrypt::PassphraseOnly)
    );
    assert_eq!(opened.status.signature, Signature::None);
    assert_eq!(kw.unwraps(), 0);
    // To a password and to alice: her key is named, so it's unwrapped and decrypts.
    let opened = pgp::open_stored(
        &store,
        &kw,
        &pgp_mime(&message("symmetric-and-alice.asc")),
        FROM,
    )
    .unwrap()
    .unwrap();
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
    assert!(shows_secret(&opened, b"protected with a password only"));
    assert_eq!(kw.unwraps(), 1);
}

/// #1433: a message encrypted to someone else unwraps none of the user's keys.
#[test]
fn a_message_to_others_unwraps_nothing() {
    let (_dir, store, kw) = store_with(&["alice.sec.asc", HEIDI_SEC]);
    let opened = pgp::open_stored(&store, &kw, &fixture("encrypted-other-key.eml"), FROM)
        .unwrap()
        .unwrap();
    assert_eq!(
        opened.status.encryption,
        Encryption::CannotDecrypt(CannotDecrypt::NoSecretKey)
    );
    assert!(opened.content.is_none());
    assert_eq!(kw.unwraps(), 0);
}

/// #1433: only the key a message names is unwrapped, matched on its encryption subkey; an
/// anonymous recipient could be any key, so all are.
#[test]
fn only_the_named_keys_are_unwrapped() {
    let secret = b"Hello, this is a secret example.";
    let cases: [(&str, &[&str], usize); 4] = [
        ("to-alice-subkey.asc", &["alice.sec.asc", HEIDI_SEC], 1),
        ("to-alice-anonymous.asc", &["alice.sec.asc", HEIDI_SEC], 2),
        ("to-alice-and-heidi.asc", &[HEIDI_SEC], 1),
        ("to-alice-and-heidi.asc", &[HEIDI_SEC, "alice.sec.asc"], 2),
    ];
    for (name, on_file, unwraps) in cases {
        let (_dir, store, kw) = store_with(on_file);
        let opened = pgp::open_stored(&store, &kw, &pgp_mime(&message(name)), FROM)
            .unwrap()
            .unwrap();
        assert_eq!(
            opened.status.encryption,
            Encryption::Decrypted,
            "{name} with {on_file:?}"
        );
        assert!(shows_secret(&opened, secret), "{name} with {on_file:?}");
        assert_eq!(kw.unwraps(), unwraps, "{name} with {on_file:?}");
    }
}

/// #1433: an expired encryption subkey still decrypts the mail sent to it before, so its key is
/// unwrapped for it.
#[test]
fn a_message_to_an_expired_subkey_still_opens() {
    let (_dir, store, kw) = store_with(&["alice.sec.asc", IVAN_SEC]);
    let opened = pgp::open_stored(
        &store,
        &kw,
        &pgp_mime(&message("to-ivan-expired-subkey.asc")),
        FROM,
    )
    .unwrap()
    .unwrap();
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
    assert!(shows_secret(&opened, b"Hello, this is a secret example."));
    assert_eq!(kw.unwraps(), 1, "ivan's key only");
}

/// #1433: in nested encryption each layer unwraps only the keys it names that aren't loaded yet,
/// so no key is unwrapped twice.
#[test]
fn nested_layers_unwrap_each_key_once() {
    let alice = public("alice.pub.asc");
    let heidi = public(HEIDI_SEC);
    let entity = b"Content-Type: text/plain; charset=utf-8\r\n\r\nThe innermost secret.\r\n";
    // An inner layer a key loaded for the outer one opens unwraps nothing more, even when it
    // names other keys too.
    let cases: [(Vec<&[u8]>, usize); 3] = [
        (vec![heidi.as_slice()], 2),
        (vec![alice.as_slice()], 1),
        (vec![heidi.as_slice(), alice.as_slice()], 1),
    ];
    for (inner_to, unwraps) in cases {
        let inner = mailcrane_pgp::encrypt(entity, &inner_to, None, NOW).unwrap();
        let inner = pgp_mime(inner.as_bytes());
        let outer = mailcrane_pgp::encrypt(&inner, &[alice.as_slice()], None, NOW).unwrap();
        let (_dir, store, kw) = store_with(&["alice.sec.asc", HEIDI_SEC]);
        let opened = pgp::open_stored(&store, &kw, &pgp_mime(outer.as_bytes()), FROM)
            .unwrap()
            .unwrap();
        assert_eq!(opened.status.encryption, Encryption::Decrypted);
        assert!(shows_secret(&opened, b"The innermost secret."));
        assert_eq!(kw.unwraps(), unwraps);
    }
}

/// The recipients reach the secrets closure: the key ids GnuPG wrote (make-recipients.sh).
#[test]
fn the_closure_is_told_who_a_layer_is_for() {
    let seen = std::cell::RefCell::new(Vec::new());
    let mut secrets = |r: &Recipients| {
        seen.borrow_mut().push(r.clone());
        Secrets {
            keys: Vec::new(),
            missing: None,
        }
    };
    let opened = open_protected(
        &pgp_mime(&message("to-alice-and-heidi.asc")),
        FROM,
        &[],
        &mut secrets,
    )
    .unwrap();
    assert_eq!(
        opened.status.encryption,
        Encryption::CannotDecrypt(CannotDecrypt::NoSecretKey)
    );
    let seen = seen.into_inner();
    assert_eq!(
        seen,
        vec![Recipients {
            ids: vec![
                RecipientId::KeyId("34431318B89C8E5A".into()),
                RecipientId::KeyId("8D0E1A129E543D9C".into()),
            ],
            anonymous: false,
        }]
    );
}

// #1428: a PGP MESSAGE block that isn't encrypted.

/// The literal in `inline-signed-only.eml`'s block, as `gpg --decrypt` prints it
/// (`make-inline-unencrypted.sh`).
const SIGNED_ONLY_TEXT: &[u8] = b"Signed, not encrypted, by Alice.\n";

/// Opens `raw` with alice's public key on file and a secrets closure that must not be called.
fn open_without_secrets(raw: &[u8]) -> Opened {
    let alice = public("alice.pub.asc");
    let keys = [PublicKey {
        key: &alice,
        on_file: true,
    }];
    let mut secrets = |_: &Recipients| -> Secrets { panic!("nothing to decrypt") };
    open_protected(raw, FROM, &keys, &mut secrets).unwrap()
}

/// `data` as a binary OpenPGP message rPGP writes, signed by alice (one-pass) when `sign` is true.
fn built(data: &[u8], sign: bool) -> Vec<u8> {
    use ::pgp::composed::{Deserializable, MessageBuilder, SignedSecretKey};
    use ::pgp::crypto::hash::HashAlgorithm;
    use ::pgp::types::Password;
    let (key, _) =
        SignedSecretKey::from_armor_single(std::io::Cursor::new(fixture("alice.sec.asc"))).unwrap();
    let mut builder = MessageBuilder::from_bytes("", data.to_vec());
    if sign {
        builder.sign(&key.primary_key, Password::empty(), HashAlgorithm::Sha256);
    }
    builder.to_vec(rand::rngs::OsRng).unwrap()
}

/// `binary` armored as a `PGP MESSAGE` block (RFC 9580 §6.2), base64 in 64-character lines.
fn armored(binary: &[u8]) -> Vec<u8> {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(binary);
    let mut out = b"-----BEGIN PGP MESSAGE-----\r\n\r\n".to_vec();
    for line in b64.as_bytes().chunks(64) {
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"-----END PGP MESSAGE-----\r\n");
    out
}

#[test]
fn an_unencrypted_block_is_read_without_asking_for_keys() {
    let stored = open_without_secrets(&fixture("inline-stored-only.eml"));
    assert_eq!(
        stored.status,
        status(Encryption::None, Signature::None, Coverage::Whole)
    );
    check(
        "inline-stored-only.eml",
        &stored,
        &Shows::Text(message("stored.txt")),
    );
    let signed = open_without_secrets(&fixture("inline-signed-only.eml"));
    assert_eq!(
        signed.status,
        status(Encryption::None, valid_on_file(), Coverage::Whole)
    );
    check(
        "inline-signed-only.eml",
        &signed,
        &Shows::Text(SIGNED_ONLY_TEXT.to_vec()),
    );
}

#[test]
fn a_changed_byte_in_a_signed_block_is_never_valid() {
    let text = b"Signed by alice, every byte of it.";
    let binary = built(text, true);
    let opened = open_without_secrets(&inline(&armored(&binary)));
    assert_eq!(opened.status.signature, valid_on_file());
    check("signed", &opened, &Shows::Text(text.to_vec()));
    let at = binary.windows(text.len()).position(|w| w == text).unwrap();
    let mut changed = binary.clone();
    changed[at] ^= 1;
    let opened = open_without_secrets(&inline(&armored(&changed)));
    assert!(
        matches!(opened.status.signature, Signature::Bad { .. }),
        "{:?}",
        opened.status
    );
    assert_eq!(opened.status.encryption, Encryption::None);
}

#[test]
fn an_unencrypted_block_that_isnt_utf8_is_shown_as_it_is() {
    let bytes = [0xff, 0xfe, 0x00, b'a', 0xc3];
    let opened = open_without_secrets(&inline(&armored(&built(&bytes, false))));
    assert_eq!(
        opened.status,
        status(Encryption::None, Signature::None, Coverage::Whole)
    );
    check("not UTF-8", &opened, &Shows::Text(bytes.to_vec()));
}

#[test]
fn an_unencrypted_block_that_cant_be_read_is_shown_as_it_came() {
    // A stored block cut short: armor that parses, packets that don't read.
    let binary = built(b"cut short before the end", false);
    let cut = armored(binary.get(..binary.len() - 8).unwrap());
    let opened = open_without_secrets(&inline(&cut));
    assert_eq!(opened.status.encryption, Encryption::None);
    assert_eq!(opened.status.signature, Signature::Unreadable);
    // The armor, as the block was found: no text read out of it.
    check("cut", &opened, &Shows::Any(ContentKind::Text));
    let shown = &opened.content.unwrap().bytes;
    assert!(shown.starts_with(b"-----BEGIN PGP MESSAGE-----"));
    assert!(!shown.windows(10).any(|w| w == b"cut short "));
}

/// `packets` in a compressed data packet (RFC 9580 §5.6) with algorithm 0, uncompressed.
fn uncompressed(packets: &[u8]) -> Vec<u8> {
    let mut body = vec![0u8];
    body.extend_from_slice(packets);
    let len = u32::try_from(body.len()).unwrap();
    let mut out = vec![0xC8, 0xFF]; // tag 8, new format, five-octet length
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&body);
    out
}

#[test]
fn an_encryption_inside_a_compressed_block_is_refused_not_shown_as_plain() {
    // #1656 review: a compressed packet (algorithm 0, RFC 9580 §5.6) around alice's encrypted
    // message isn't encrypted at its top level, but it isn't plain either.
    use std::io::Read as _;
    let mut encrypted = Vec::new();
    ::pgp::armor::Dearmor::new(std::io::Cursor::new(message("encrypted-alice.asc")))
        .read_to_end(&mut encrypted)
        .unwrap();
    let opened = open_without_secrets(&inline(&armored(&uncompressed(&encrypted))));
    assert_eq!(
        opened.status.encryption,
        Encryption::CannotDecrypt(CannotDecrypt::Unsupported)
    );
    assert!(opened.content.is_none());
}

#[test]
fn a_signed_block_with_no_signature_left_is_unreadable_not_unsigned() {
    // #1656 review: rPGP drops a one-pass signature whose hash it can't compute, so the list of
    // signatures can be empty for a signed block. Its one-pass packet names hash 110 (private).
    let mut binary = built(b"signed with a hash nobody knows", true);
    // The one-pass signature packet (tag 4, new format): version 3, type, hash, ...
    let ops = binary
        .windows(3)
        .position(|w| w[0] == 0xC4 && w[1] == 13 && w[2] == 3)
        .unwrap();
    binary[ops + 4] = 110;
    let opened = open_without_secrets(&inline(&armored(&binary)));
    assert_eq!(opened.status.encryption, Encryption::None);
    assert_eq!(opened.status.signature, Signature::Unreadable);
    // Read, not refused: its text is shown.
    check(
        "unknown hash",
        &opened,
        &Shows::Text(b"signed with a hash nobody knows".to_vec()),
    );
    // The same block encrypted to alice: decrypted, and still unreadable, not unsigned.
    let opened = open_two_signed(&encrypted_to_alice(&binary), false);
    assert_eq!(opened.status.encryption, Encryption::Decrypted);
    assert_eq!(opened.status.signature, Signature::Unreadable);
    check(
        "unknown hash, encrypted",
        &opened,
        &Shows::Text(b"signed with a hash nobody knows".to_vec()),
    );
}

#[test]
fn an_encryption_under_a_one_pass_signature_is_refused_not_shown_as_plain() {
    // #1656 review: a one-pass signature, then alice's encrypted message where the literal
    // should be, then the signature. rPGP reads that as signed, with the ciphertext as its data.
    use ::pgp::packet::{Packet, PacketParser};
    use ::pgp::ser::Serialize;
    let text = b"Never shown as the ciphertext.";
    let signed = built(text, true);
    let mut binary = Vec::new();
    let mut replaced = 0;
    for packet in PacketParser::new(std::io::BufReader::new(signed.as_slice())) {
        let packet = packet.unwrap();
        if matches!(packet, Packet::LiteralData(_)) {
            replaced += 1;
            let mut literal = Vec::new();
            packet.to_writer(&mut literal).unwrap();
            binary.extend_from_slice(&encrypted_to_alice(&literal));
        } else {
            packet.to_writer(&mut binary).unwrap();
        }
    }
    assert_eq!(replaced, 1);
    // Deeper: a one-pass signature over a compressed packet holding another one-pass signature
    // over a compressed packet holding the encryption.
    let nested = {
        let packets: Vec<Packet> = PacketParser::new(std::io::BufReader::new(signed.as_slice()))
            .map(Result::unwrap)
            .collect();
        let mut ops = Vec::new();
        packets[0].to_writer(&mut ops).unwrap();
        let mut sig = Vec::new();
        packets[2].to_writer(&mut sig).unwrap();
        let mut literal = Vec::new();
        packets[1].to_writer(&mut literal).unwrap();
        let layer = |inside: &[u8]| [ops.as_slice(), &uncompressed(inside), &sig].concat();
        layer(&layer(&encrypted_to_alice(&literal)))
    };
    for (what, block) in [("one-pass", &binary), ("nested", &nested)] {
        let opened = open_without_secrets(&inline(&armored(block)));
        assert_eq!(
            opened.status.encryption,
            Encryption::CannotDecrypt(CannotDecrypt::Unsupported),
            "{what}"
        );
        assert!(opened.content.is_none(), "{what}");
        // Inside an encryption, too.
        let opened = open_two_signed(&encrypted_to_alice(block), false);
        assert_eq!(
            opened.status.encryption,
            Encryption::CannotDecrypt(CannotDecrypt::Unsupported),
            "{what}"
        );
        assert!(opened.content.is_none(), "{what}");
    }
}

#[test]
fn an_unencrypted_block_this_build_cant_decompress_is_shown_as_it_came() {
    // #1656 review: BZip2 (RFC 9580 §9.4, algorithm 3) is off in this build. A stored block
    // compressed with it isn't encrypted, so it's shown as it came, not as one that won't decrypt.
    let mut body = vec![3u8]; // BZip2
    body.extend_from_slice(b"BZh91AY&SY not read any further");
    let len = u32::try_from(body.len()).unwrap();
    let mut compressed = vec![0xC8, 0xFF]; // tag 8, new format, five-octet length
    compressed.extend_from_slice(&len.to_be_bytes());
    compressed.extend_from_slice(&body);
    let opened = open_without_secrets(&inline(&armored(&compressed)));
    assert_eq!(opened.status.encryption, Encryption::None);
    assert_eq!(opened.status.signature, Signature::Unreadable);
    check("bzip2", &opened, &Shows::Any(ContentKind::Text));
    let shown = &opened.content.unwrap().bytes;
    assert!(shown.starts_with(b"-----BEGIN PGP MESSAGE-----"));
}

/// `text` signed (one-pass) by alice and heidi, in that order or the other. With `forge`, alice's
/// signature is swapped for one she made over other text, as when someone changes what alice
/// signed and adds their own valid signature (#1664): hers is then Bad, heidi's Valid.
fn signed_by_two(text: &[u8], alice_first: bool, forge: bool) -> Vec<u8> {
    use ::pgp::composed::{Deserializable, MessageBuilder, SignedSecretKey};
    use ::pgp::crypto::hash::HashAlgorithm;
    use ::pgp::packet::{Packet, PacketParser};
    use ::pgp::ser::Serialize;
    use ::pgp::types::{KeyDetails, Password};
    let secret = |name: &str| {
        SignedSecretKey::from_armor_single(std::io::Cursor::new(fixture(name)))
            .unwrap()
            .0
    };
    let alice = secret("alice.sec.asc");
    let heidi = secret(HEIDI_SEC);
    let mut builder = MessageBuilder::from_bytes("", text.to_vec());
    let order = if alice_first {
        [&alice, &heidi]
    } else {
        [&heidi, &alice]
    };
    for key in order {
        builder.sign(&key.primary_key, Password::empty(), HashAlgorithm::Sha256);
    }
    let both = builder.to_vec(rand::rngs::OsRng).unwrap();
    if !forge {
        return both;
    }
    let packets = |bytes: &[u8]| -> Vec<Packet> {
        PacketParser::new(std::io::BufReader::new(bytes))
            .map(Result::unwrap)
            .collect()
    };
    let mut other = MessageBuilder::from_bytes("", b"What alice really wrote.".to_vec());
    other.sign(&alice.primary_key, Password::empty(), HashAlgorithm::Sha256);
    let alice_fp = alice.primary_key.fingerprint();
    let is_alices = |p: &Packet| matches!(p, Packet::Signature(sig) if sig.issuer_fingerprint().iter().any(|f| **f == alice_fp));
    let hers = packets(&other.to_vec(rand::rngs::OsRng).unwrap())
        .into_iter()
        .find(|p| is_alices(p))
        .unwrap();
    let mut forged = Vec::new();
    let mut swapped = 0;
    for packet in packets(&both) {
        let packet = if is_alices(&packet) {
            swapped += 1;
            hers.clone()
        } else {
            packet
        };
        packet.to_writer(&mut forged).unwrap();
    }
    assert_eq!(swapped, 1);
    forged
}

/// `plain` (an OpenPGP message's packets) encrypted to alice's subkey (RFC 9580 §5.1, §5.13).
fn encrypted_to_alice(plain: &[u8]) -> Vec<u8> {
    use ::pgp::composed::{Deserializable, SignedPublicKey};
    use ::pgp::crypto::sym::SymmetricKeyAlgorithm;
    use ::pgp::packet::{Packet, PublicKeyEncryptedSessionKey, SymEncryptedProtectedData};
    use ::pgp::ser::Serialize;
    let (alice, _) =
        SignedPublicKey::from_armor_single(std::io::Cursor::new(fixture("alice.pub.asc"))).unwrap();
    let alg = SymmetricKeyAlgorithm::AES128;
    let session_key = alg.new_session_key(rand::rngs::OsRng);
    let pkesk = PublicKeyEncryptedSessionKey::from_session_key_v3(
        rand::rngs::OsRng,
        &session_key,
        alg,
        &alice.public_subkeys[0],
    )
    .unwrap();
    let seipd = SymEncryptedProtectedData::encrypt_seipdv1(
        rand::rngs::OsRng,
        alg,
        session_key.as_ref(),
        plain,
    )
    .unwrap();
    let mut out = Vec::new();
    Packet::from(pkesk).to_writer(&mut out).unwrap();
    Packet::from(seipd).to_writer(&mut out).unwrap();
    out
}

/// Opens `binary` as an inline block as alice, with heidi's public key known (not on file) when
/// `with_heidi`.
fn open_two_signed(binary: &[u8], with_heidi: bool) -> Opened {
    open_with_heidi(&inline(&armored(binary)), with_heidi)
}

/// Opens the mail `raw` as alice, with heidi's public key known (not on file) when `with_heidi`.
fn open_with_heidi(raw: &[u8], with_heidi: bool) -> Opened {
    let alice = public("alice.pub.asc");
    let heidi = public(HEIDI_SEC);
    let mut keys = vec![PublicKey {
        key: &alice,
        on_file: true,
    }];
    if with_heidi {
        keys.push(PublicKey {
            key: &heidi,
            on_file: false,
        });
    }
    let mut secrets = |_: &Recipients| Secrets {
        keys: vec![alice_secret()],
        missing: None,
    };
    open_protected(raw, FROM, &keys, &mut secrets).unwrap()
}

/// A signature by alice over other data and one by heidi over `data`, for the detached
/// (`cleartext` false) or cleartext signature paths: alice's is Bad, heidi's Valid (#1664).
fn forged_pair(data: &[u8], alice_first: bool, cleartext: bool) -> Vec<::pgp::packet::Signature> {
    use ::pgp::composed::{
        CleartextSignedMessage, Deserializable, DetachedSignature, SignedSecretKey,
    };
    use ::pgp::crypto::hash::HashAlgorithm;
    use ::pgp::types::Password;
    let secret = |name: &str| {
        SignedSecretKey::from_armor_single(std::io::Cursor::new(fixture(name)))
            .unwrap()
            .0
    };
    let sign = |name: &str, over: &[u8]| {
        let key = secret(name);
        if cleartext {
            let text = std::str::from_utf8(over).unwrap();
            CleartextSignedMessage::sign(
                rand::rngs::OsRng,
                text,
                &key.primary_key,
                &Password::empty(),
            )
            .unwrap()
            .signatures()[0]
                .clone()
        } else {
            DetachedSignature::sign_binary_data(
                rand::rngs::OsRng,
                &key.primary_key,
                &Password::empty(),
                HashAlgorithm::Sha256,
                over,
            )
            .unwrap()
            .signature
        }
    };
    let hers = sign("alice.sec.asc", b"What alice really wrote.");
    let heidis = sign(HEIDI_SEC, data);
    if alice_first {
        vec![hers, heidis]
    } else {
        vec![heidis, hers]
    }
}

/// `sigs` as one armored `PGP SIGNATURE` block (RFC 9580 §6.2).
fn armored_signatures(sigs: &[::pgp::packet::Signature]) -> Vec<u8> {
    use ::pgp::packet::Packet;
    use ::pgp::ser::Serialize;
    let mut binary = Vec::new();
    for sig in sigs {
        Packet::from(sig.clone()).to_writer(&mut binary).unwrap();
    }
    armored_packets(&binary)
}

/// A detached binary signature by `name`'s primary key over `data`.
fn detached_by(name: &str, data: &[u8]) -> ::pgp::packet::Signature {
    use ::pgp::composed::{Deserializable, DetachedSignature, SignedSecretKey};
    use ::pgp::crypto::hash::HashAlgorithm;
    use ::pgp::types::Password;
    let (key, _) = SignedSecretKey::from_armor_single(std::io::Cursor::new(fixture(name))).unwrap();
    DetachedSignature::sign_binary_data(
        rand::rngs::OsRng,
        &key.primary_key,
        &Password::empty(),
        HashAlgorithm::Sha256,
        data,
    )
    .unwrap()
    .signature
}

/// `sig` as a v4 signature packet (RFC 9580 §5.2.3) whose hash algorithm octet is 110, a
/// private/experimental id no build verifies: its key is known, but it can't be checked.
fn with_unknown_hash(sig: &::pgp::packet::Signature) -> Vec<u8> {
    use ::pgp::ser::Serialize;
    let mut body = Vec::new();
    sig.to_writer(&mut body).unwrap();
    assert_eq!(body[0], 4, "a v4 signature");
    body[3] = 110;
    // New-format header, tag 2 (RFC 9580 §4.2.1): one- or two-octet length.
    let mut packet = vec![0xC2];
    let len = body.len();
    if len < 192 {
        packet.push(len as u8);
    } else {
        let n = len - 192;
        packet.extend_from_slice(&[(n >> 8) as u8 + 192, (n & 0xFF) as u8]);
    }
    packet.extend_from_slice(&body);
    packet
}

#[test]
fn a_signature_that_cant_be_checked_never_outranks_a_checked_one() {
    // #1669: heidi's signature with an unknown hash can't be checked. Next to alice's Valid it
    // leaves Valid, next to alice's Bad it leaves Bad, in either order; alone it's unreadable.
    let entity = signed_part(&multipart_signed(b"placeholder\r\n"));
    let uncheckable = with_unknown_hash(&detached_by(HEIDI_SEC, &entity));
    let packet = |sig: ::pgp::packet::Signature| {
        use ::pgp::packet::Packet;
        use ::pgp::ser::Serialize;
        let mut out = Vec::new();
        Packet::from(sig).to_writer(&mut out).unwrap();
        out
    };
    let valid = packet(detached_by("alice.sec.asc", &entity));
    let bad = packet(detached_by("alice.sec.asc", b"What alice really wrote."));
    let open = |first: &[u8], second: &[u8]| {
        let raw = multipart_signed(&armored_packets(&[first, second].concat()));
        open_with_heidi(&raw, true).status.signature
    };
    for (alice, want) in [
        (&valid, valid_on_file()),
        (
            &bad,
            Signature::Bad {
                fingerprint: ALICE.to_string(),
            },
        ),
    ] {
        assert_eq!(open(alice, &uncheckable), want);
        assert_eq!(open(&uncheckable, alice), want);
    }
    assert_eq!(
        open_with_heidi(&multipart_signed(&armored_packets(&uncheckable)), true)
            .status
            .signature,
        Signature::Unreadable
    );
}

/// `binary` (from [`signed_by_two`]) with heidi's one-pass signature packet naming hash 110, a
/// private id no build computes, so her signature can't be checked (#1669).
fn heidis_hash_unknown(binary: &[u8]) -> Vec<u8> {
    use ::pgp::composed::{Deserializable, SignedSecretKey};
    use ::pgp::types::KeyDetails;
    let (heidi, _) =
        SignedSecretKey::from_armor_single(std::io::Cursor::new(fixture(HEIDI_SEC))).unwrap();
    let id = heidi.primary_key.legacy_key_id();
    let id: &[u8] = id.as_ref();
    let mut out = binary.to_vec();
    // A one-pass signature packet (tag 4, new format, 13 octets): version 3, type, hash, key
    // algorithm, key ID, nested flag (RFC 9580 §5.4).
    let ops = out
        .windows(15)
        .position(|w| w[0] == 0xC4 && w[1] == 13 && w[2] == 3 && &w[6..14] == id)
        .unwrap();
    out[ops + 4] = 110;
    out
}

#[test]
fn a_one_pass_signature_that_cant_be_checked_is_never_bad() {
    // #1669 on the one-pass path, signed-only and encrypted: heidi's signature can't be checked.
    // rPGP 0.21 then leaves her signature out and pairs the ones after it with the wrong hash,
    // so alice's can be checked only when heidi's one-pass packet comes after hers; otherwise
    // nothing is known, and the block shows as unreadable, never as changed.
    let text = b"Signed by alice and heidi.";
    for alice_first in [true, false] {
        for forge in [false, true] {
            let binary = heidis_hash_unknown(&signed_by_two(text, alice_first, forge));
            for opened in [
                open_two_signed(&binary, true),
                open_two_signed(&encrypted_to_alice(&binary), true),
            ] {
                let want = match (alice_first, forge) {
                    (true, false) => valid_on_file(),
                    (true, true) => Signature::Bad {
                        fingerprint: ALICE.to_string(),
                    },
                    (false, _) => Signature::Unreadable,
                };
                assert_eq!(
                    opened.status.signature, want,
                    "alice first: {alice_first}, forged: {forge}"
                );
            }
        }
    }
}

/// Binary OpenPGP packets as one armored `PGP SIGNATURE` block (RFC 9580 §6.2).
fn armored_packets(binary: &[u8]) -> Vec<u8> {
    use base64::Engine as _;
    let b64 = base64::engine::general_purpose::STANDARD.encode(binary);
    let mut out = b"-----BEGIN PGP SIGNATURE-----\r\n\r\n".to_vec();
    for line in b64.as_bytes().chunks(64) {
        out.extend_from_slice(line);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"-----END PGP SIGNATURE-----\r\n");
    out
}

/// An RFC 3156 `multipart/signed` mail whose signature part is `signature`.
fn multipart_signed(signature: &[u8]) -> Vec<u8> {
    let mut raw = b"From: Alice Example <alice@example.org>\r\n\
To: Alice Example <alice@example.org>\r\n\
Subject: signed\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/signed; protocol=\"application/pgp-signature\"; micalg=pgp-sha256; boundary=\"s1\"\r\n\
\r\n\
--s1\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Changed after alice signed it.\r\n\
--s1\r\n\
Content-Type: application/pgp-signature\r\n\
\r\n"
        .to_vec();
    raw.extend_from_slice(signature);
    raw.extend_from_slice(b"--s1--\r\n");
    raw
}

#[test]
fn a_bad_detached_or_cleartext_signature_is_never_hidden_by_a_valid_one() {
    // #1664 on the two other paths that judge a layer's signatures: a PGP/MIME detached
    // signature and a cleartext-signed block, alice's Bad and heidi's Valid in either order.
    let entity = signed_part(&multipart_signed(b"placeholder\r\n"));
    let text = "Changed after alice signed it.\r\n";
    for alice_first in [true, false] {
        let detached = multipart_signed(&armored_signatures(&forged_pair(
            &entity,
            alice_first,
            false,
        )));
        let sigs = forged_pair(text.as_bytes(), alice_first, true);
        let cleartext = ::pgp::composed::CleartextSignedMessage::new_many(text, |_| Ok(sigs))
            .unwrap()
            .to_armored_bytes(Default::default())
            .unwrap();
        for (path, raw) in [("detached", detached), ("cleartext", inline(&cleartext))] {
            let opened = open_with_heidi(&raw, true);
            assert!(
                matches!(&opened.status.signature, Signature::Bad { fingerprint } if fingerprint == ALICE),
                "{path}, alice first: {alice_first}: {:?}",
                opened.status
            );
        }
        // Heidi's alone is valid on both paths, so the Bad above is alice's, not a broken build.
        let heidi_only = |cleartext: bool| {
            let mut sigs = forged_pair(
                if cleartext { text.as_bytes() } else { &entity },
                true,
                cleartext,
            );
            sigs.remove(0);
            sigs
        };
        let detached = multipart_signed(&armored_signatures(&heidi_only(false)));
        let sigs = heidi_only(true);
        let cleartext = ::pgp::composed::CleartextSignedMessage::new_many(text, |_| Ok(sigs))
            .unwrap()
            .to_armored_bytes(Default::default())
            .unwrap();
        for (path, raw) in [("detached", detached), ("cleartext", inline(&cleartext))] {
            let opened = open_with_heidi(&raw, true);
            assert!(
                matches!(
                    &opened.status.signature,
                    Signature::Valid {
                        binding: Binding::NotOnFileForSender,
                        ..
                    }
                ),
                "{path} heidi only: {:?}",
                opened.status
            );
        }
    }
}

#[test]
fn a_bad_signature_is_never_hidden_by_another_valid_one() {
    // #1664 criteria 1 and 2: alice's signature made Bad, heidi's Valid, in either order, in a
    // signed-only block and in a signed-then-encrypted one.
    let text = b"Changed after alice signed it.";
    for alice_first in [true, false] {
        let forged = signed_by_two(text, alice_first, true);
        let plain = open_two_signed(&forged, true);
        assert_eq!(plain.status.encryption, Encryption::None);
        assert!(
            matches!(&plain.status.signature, Signature::Bad { fingerprint } if fingerprint == ALICE),
            "alice first: {alice_first}: {:?}",
            plain.status
        );
        let sealed = open_two_signed(&encrypted_to_alice(&forged), true);
        assert_eq!(
            sealed.status.encryption,
            Encryption::Decrypted,
            "{:?}",
            sealed.status
        );
        assert!(
            matches!(&sealed.status.signature, Signature::Bad { fingerprint } if fingerprint == ALICE),
            "alice first: {alice_first}: {:?}",
            sealed.status
        );
    }
}

#[test]
fn two_good_signatures_or_a_good_and_an_unknown_one_stay_valid() {
    // #1664 criteria 3 and 4, unchanged by the fix: alice's binding when one valid signature is
    // hers; with heidi's key missing, her signature is unknown and alice's valid one stands.
    let text = b"Signed by alice and heidi.";
    for alice_first in [true, false] {
        let both = signed_by_two(text, alice_first, false);
        for opened in [
            open_two_signed(&both, true),
            open_two_signed(&both, false),
            open_two_signed(&encrypted_to_alice(&both), true),
        ] {
            assert_eq!(
                opened.status.signature,
                valid_on_file(),
                "alice first: {alice_first}: {:?}",
                opened.status
            );
            check("two signed", &opened, &Shows::Text(text.to_vec()));
        }
    }
}

#[test]
fn an_unencrypted_block_inside_other_text_is_not_opened() {
    // As `inline-encrypted-partial.eml`: a PGP MESSAGE block with text around it is left alone,
    // so it can't be partial coverage.
    let mut raw = inline(b"Look at this:\r\n\r\n");
    raw.extend_from_slice(&armored(&built(b"stored", false)));
    let alice = public("alice.pub.asc");
    let keys = [PublicKey {
        key: &alice,
        on_file: true,
    }];
    let mut secrets = |_: &Recipients| -> Secrets { panic!("nothing to decrypt") };
    assert!(open_protected(&raw, FROM, &keys, &mut secrets).is_none());
}
