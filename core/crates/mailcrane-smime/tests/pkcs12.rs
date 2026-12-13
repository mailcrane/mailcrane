//! PKCS #12 import of the OpenSSL-made files (`*.p12`, from `make-fixtures.sh`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{fixture, PASSWORD};
use mailcrane_smime::pkcs12::{parse, Pkcs12Error};
use mailcrane_smime::KeyAlgorithm;

fn alice(name: &str, password: &str) {
    let contents = parse(&fixture(name), password).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(contents.leaf.der, fixture("alice.der"), "{name} leaf");
    assert_eq!(contents.chain.len(), 1, "{name} chain");
    assert_eq!(contents.chain[0].der, fixture("ca.der"), "{name} chain");
    assert_eq!(contents.key.algorithm(), KeyAlgorithm::Rsa, "{name}");
    assert!(contents.key.pkcs8_der().len() > 1000, "{name} key");
}

#[test]
fn every_cipher_openssl_writes_imports() {
    for name in [
        "alice-pbes2-aes.p12",
        "alice-legacy-rc2-40.p12",
        "alice-3des.p12",
        "alice-rc2-128.p12",
        "alice-pbes2-3des.p12",
        "alice-pbes2-rc2.p12",
        "alice-no-mac.p12",
    ] {
        alice(name, PASSWORD);
    }
}

#[test]
fn empty_and_non_ascii_passwords_import() {
    alice("alice-empty-password.p12", "");
    alice("alice-emoji-password.p12", "p\u{e4}ssw\u{f6}rd-\u{1F512}");
}

#[test]
fn a_wrong_password_is_reported_as_such() {
    for name in [
        "alice-pbes2-aes.p12",
        "alice-legacy-rc2-40.p12",
        "alice-empty-password.p12",
    ] {
        assert_eq!(
            parse(&fixture(name), "wrong").err(),
            Some(Pkcs12Error::WrongPassword),
            "{name}"
        );
    }
    // Without a MAC the wrong password shows as a decryption failure.
    assert_eq!(
        parse(&fixture("alice-no-mac.p12"), "wrong").err(),
        Some(Pkcs12Error::WrongPassword)
    );
    // #2146 self-review: these wrong passwords leave valid padding (about 1 in 256 do), so
    // they decrypt to garbage the parser refuses. That's still a wrong password, not a
    // corrupt file (they were reported as Malformed).
    for wrong in ["wrong-568", "wrong-830", "wrong-869"] {
        assert_eq!(
            parse(&fixture("alice-no-mac.p12"), wrong).err(),
            Some(Pkcs12Error::WrongPassword),
            "{wrong}"
        );
    }
}

#[test]
fn rc4_is_refused_as_a_legacy_cipher() {
    assert_eq!(
        parse(&fixture("alice-rc4.p12"), PASSWORD).err(),
        Some(Pkcs12Error::LegacyCipher)
    );
}

#[test]
fn too_many_iterations_are_refused_before_deriving_anything() {
    let started = std::time::Instant::now();
    assert_eq!(
        parse(&fixture("alice-high-iterations.p12"), PASSWORD).err(),
        Some(Pkcs12Error::OverLimit)
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn files_without_a_key_or_its_certificate_are_refused() {
    assert_eq!(
        parse(&fixture("certs-only.p12"), PASSWORD).err(),
        Some(Pkcs12Error::NoKey)
    );
    assert_eq!(
        parse(&fixture("key-only.p12"), PASSWORD).err(),
        Some(Pkcs12Error::NoMatchingCertificate)
    );
}

#[test]
fn ec_identities_import_and_other_keys_are_unsupported() {
    let carol = parse(&fixture("carol-p256.p12"), PASSWORD).unwrap();
    assert_eq!(carol.key.algorithm(), KeyAlgorithm::EcdsaP256);
    assert_eq!(carol.leaf.der, fixture("carol.der"));
    let dave = parse(&fixture("dave-p384.p12"), PASSWORD).unwrap();
    assert_eq!(dave.key.algorithm(), KeyAlgorithm::EcdsaP384);
    assert!(dave.chain.is_empty());
    assert_eq!(
        parse(&fixture("frank-ed25519.p12"), PASSWORD).err(),
        Some(Pkcs12Error::UnsupportedKey)
    );
}

#[test]
fn a_pem_file_named_p12_is_malformed() {
    assert_eq!(
        parse(&fixture("pem-renamed.p12"), PASSWORD).err(),
        Some(Pkcs12Error::Malformed)
    );
    assert_eq!(
        parse(&fixture("alice.der"), PASSWORD).err(),
        Some(Pkcs12Error::Malformed)
    );
}

#[test]
fn errors_and_debug_output_never_show_the_password_or_key() {
    let contents = parse(&fixture("alice-pbes2-aes.p12"), PASSWORD).unwrap();
    let shown = format!("{contents:?}");
    assert!(!shown.contains(PASSWORD));
    assert!(shown.contains("PrivateKeyMaterial"));
    assert!(!shown.contains("pkcs8"));
    let err = parse(&fixture("alice-pbes2-aes.p12"), "secret-guess").unwrap_err();
    assert!(!format!("{err} {err:?}").contains("secret-guess"));
}
