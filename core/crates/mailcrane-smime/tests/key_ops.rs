//! The test key operations end to end: import from PKCS #12, sign, verify against the
//! certificate, unwrap a CMS content key, and validate the chain.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{fixture, PASSWORD};
use mailcrane_smime::test_ops::{TestChainValidator, TestKeyOps};
use mailcrane_smime::{
    parse_content_info, pkcs12, ChainStatus, ChainUsage, ChainValidator, CmsContent, KeyOpsError,
    KeyTransport, Revocation, SignatureAlgorithm, SmimeKeyOps, SmimeKeyStore, REVOCATION,
};
use rsa::pkcs1::DecodeRsaPublicKey;
use sha2::{Digest, Sha256};

fn import(store: &TestKeyOps, alias: &str, file: &str) {
    let contents = pkcs12::parse(&fixture(file), PASSWORD).unwrap();
    let chain: Vec<Vec<u8>> = std::iter::once(contents.leaf.der.clone())
        .chain(contents.chain.iter().map(|c| c.der.clone()))
        .collect();
    store
        .import_private_key(
            alias,
            contents.key.algorithm(),
            contents.key.pkcs8_der(),
            &chain,
        )
        .unwrap();
}

fn spki_key(der: &[u8]) -> Vec<u8> {
    use der::Decode;
    let cert = x509_cert::Certificate::from_der(der).unwrap();
    cert.tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .raw_bytes()
        .to_vec()
}

#[test]
fn an_imported_rsa_key_signs_what_its_certificate_verifies() {
    let store = TestKeyOps::new();
    import(&store, "alice", "alice-pbes2-aes.p12");
    assert!(store.has_key("alice"));
    assert_eq!(store.aliases().unwrap(), ["alice"]);
    let digest = Sha256::digest(b"hello");
    let sig = store
        .sign("alice", SignatureAlgorithm::RsaPkcs1Sha256, &digest)
        .unwrap();
    let public = rsa::RsaPublicKey::from_pkcs1_der(&spki_key(&fixture("alice.der"))).unwrap();
    public
        .verify(rsa::Pkcs1v15Sign::new::<Sha256>(), &digest, &sig)
        .unwrap();
    assert_eq!(
        store.sign("alice", SignatureAlgorithm::RsaPkcs1Sha256, &digest[..31]),
        Err(KeyOpsError::Failed {
            reason: "digest length"
        })
    );
    assert_eq!(
        store.sign("alice", SignatureAlgorithm::EcdsaSha256, &digest),
        Err(KeyOpsError::Unsupported)
    );
}

#[test]
fn an_imported_ec_key_signs_what_its_certificate_verifies() {
    use p256::ecdsa::signature::hazmat::PrehashVerifier;
    let store = TestKeyOps::new();
    import(&store, "carol", "carol-p256.p12");
    let digest = Sha256::digest(b"hello");
    let sig = store
        .sign("carol", SignatureAlgorithm::EcdsaSha256, &digest)
        .unwrap();
    let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(&spki_key(&fixture("carol.der"))).unwrap();
    key.verify_prehash(&digest, &p256::ecdsa::Signature::from_der(&sig).unwrap())
        .unwrap();
    assert_eq!(
        store.decrypt_key_transport("carol", KeyTransport::Pkcs1v15, &[0; 32]),
        Err(KeyOpsError::Unsupported)
    );
}

#[test]
fn alice_unwraps_the_content_key_openssl_sent_her() {
    let store = TestKeyOps::new();
    import(&store, "alice", "alice-legacy-rc2-40.p12");
    for (name, padding) in [
        ("cms-enveloped.der", KeyTransport::Pkcs1v15),
        ("cms-enveloped-oaep.der", KeyTransport::OaepSha1),
    ] {
        let CmsContent::Enveloped(e) = parse_content_info(&fixture(name)).unwrap() else {
            panic!("{name} isn't enveloped");
        };
        let wrapped = e.recipients[0].encrypted_key.clone().unwrap();
        let key = store
            .decrypt_key_transport("alice", padding, &wrapped)
            .unwrap();
        assert_eq!(key.len(), 32, "{name}: an AES-256 key");
    }
}

#[test]
fn a_missing_or_deleted_alias_is_reported() {
    let store = TestKeyOps::new();
    import(&store, "alice", "alice-pbes2-aes.p12");
    store.delete_key("alice").unwrap();
    store.delete_key("alice").unwrap();
    assert!(!store.has_key("alice"));
    assert_eq!(
        store.sign("alice", SignatureAlgorithm::RsaPkcs1Sha256, &[0; 32]),
        Err(KeyOpsError::AliasMissing)
    );
}

const IN_2030: i64 = 1_893_456_000;

#[test]
fn the_test_validator_trusts_only_its_roots_and_their_dates() {
    let alice = vec![fixture("alice.der"), fixture("ca.der")];
    let trusting = TestChainValidator::new(vec![fixture("ca.der")]);
    assert_eq!(
        trusting.validate(&alice, IN_2030, ChainUsage::Signing),
        ChainStatus::Trusted
    );
    assert_eq!(
        trusting.validate(&alice[..1], IN_2030, ChainUsage::Encryption),
        ChainStatus::Trusted
    );
    assert_eq!(
        trusting.validate(&alice, 0, ChainUsage::Signing),
        ChainStatus::NotYetValid
    );
    assert_eq!(
        trusting.validate(&alice, 4_000_000_000, ChainUsage::Signing),
        ChainStatus::Expired
    );
    let carol = vec![fixture("carol.der")];
    assert_eq!(
        trusting.validate(&carol, IN_2030, ChainUsage::Signing),
        ChainStatus::Trusted
    );
    assert_eq!(
        trusting.validate(&carol, IN_2030, ChainUsage::Encryption),
        ChainStatus::Untrusted
    );
    let empty = TestChainValidator::new(Vec::new());
    assert_eq!(
        empty.validate(&alice, IN_2030, ChainUsage::Signing),
        ChainStatus::Untrusted
    );
    assert_eq!(
        empty.validate(&[], IN_2030, ChainUsage::Signing),
        ChainStatus::Failed
    );
    assert_eq!(REVOCATION, Revocation::NotChecked);
}
