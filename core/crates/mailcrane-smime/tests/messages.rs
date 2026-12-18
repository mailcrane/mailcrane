//! Verifying and decrypting the message fixtures in `tests/fixtures/smime/messages/` (#667).
//! What each must give comes from OpenSSL's own `-verify` and `-decrypt` (the committed
//! `.expected` files) and the RFCs, not from this code.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{detached, message, pkcs7_mime, tlv, PASSWORD};
use der::{Any, Decode, Encode, Tag, Tagged};
use mailcrane_smime::test_ops::TestKeyOps;
use mailcrane_smime::{
    decrypt, is_signed_data, parse_certificate, pkcs12, verify_detached, verify_opaque, CertInfo,
    DecryptError, KeyOpsError, KeyTransport, OwnKey, SignatureAlgorithm, SignerCheck, SmimeKeyOps,
    SmimeKeyStore, VerifyError, MAX_CHECKED_SIGNERS,
};
use proptest::prelude::*;
use zeroize::Zeroizing;

fn expected(name: &str) -> Vec<u8> {
    message(&format!("{name}.expected"))
}

fn cert(name: &str) -> CertInfo {
    parse_certificate(&message(&format!("{name}.der"))).unwrap()
}

/// Verifies a `multipart/signed` fixture and returns its only signer's check.
fn detached_check(name: &str) -> SignerCheck {
    let (content, signature) = detached(&message(&format!("{name}.eml")));
    let verified = verify_detached(&signature, &content).unwrap();
    assert_eq!(verified.signers.len(), 1, "{name}");
    verified.signers[0].check
}

#[test]
fn every_signed_fixture_verifies_as_openssl_says() {
    for (name, check) in [
        ("signed-trusted", SignerCheck::Valid),
        ("signed-other-address", SignerCheck::Valid),
        ("signed-self-signed", SignerCheck::Valid),
        ("signed-expired", SignerCheck::Valid),
        ("signed-server-auth", SignerCheck::Valid),
        ("signed-pss", SignerCheck::Valid),
        ("signed-ecdsa", SignerCheck::Valid),
        ("signed-cades", SignerCheck::Valid),
        ("signed-no-attributes", SignerCheck::Valid),
        ("signed-with-chain", SignerCheck::Valid),
        ("signed-sha1", SignerCheck::WeakHash),
        // OpenSSL still verifies MD5; Mailcrane never reads it as valid (#667).
        ("signed-md5", SignerCheck::Unreadable),
        ("signed-tampered", SignerCheck::Bad),
    ] {
        assert_eq!(detached_check(name), check, "{name}");
        let openssl = String::from_utf8(expected(name)).unwrap();
        let cryptographically_good =
            !openssl.contains("verification failure") || openssl.contains("Verify error:");
        assert_eq!(
            cryptographically_good,
            check != SignerCheck::Bad,
            "{name} disagrees with OpenSSL: {openssl}"
        );
    }
}

#[test]
fn the_signer_certificate_and_capabilities_come_back() {
    let (content, signature) = detached(&message("signed-trusted.eml"));
    let verified = verify_detached(&signature, &content).unwrap();
    let signer = &verified.signers[0];
    assert_eq!(signer.certificate.as_ref().unwrap().der, cert("bob").der);
    assert!(
        signer.capabilities.is_some(),
        "OpenSSL sends SMIMECapabilities"
    );
    assert!(verified.content.is_none());
    assert!(verified.certificates.contains(&cert("bob").der));
    let (content, signature) = detached(&message("signed-with-chain.eml"));
    let verified = verify_detached(&signature, &content).unwrap();
    assert!(verified.certificates.contains(&cert("ca").der));
}

#[test]
fn a_detached_signature_over_other_bytes_is_bad() {
    let (mut content, signature) = detached(&message("signed-trusted.eml"));
    // A relay that strips trailing whitespace, or adds it.
    content.extend_from_slice(b" ");
    assert_eq!(
        verify_detached(&signature, &content).unwrap().signers[0].check,
        SignerCheck::Bad
    );
    // Bare LF where CRLF was signed: the caller canonicalises; unchanged bytes don't verify.
    let (content, signature) = detached(&message("signed-trusted.eml"));
    let lf: Vec<u8> = String::from_utf8(content)
        .unwrap()
        .replace("\r\n", "\n")
        .into_bytes();
    assert_eq!(
        verify_detached(&signature, &lf).unwrap().signers[0].check,
        SignerCheck::Bad
    );
}

#[test]
fn an_opaque_streamed_signature_verifies_and_returns_its_content() {
    let cms = pkcs7_mime(&message("signed-opaque-stream.eml"));
    let verified = verify_opaque(&cms).unwrap();
    assert_eq!(verified.signers[0].check, SignerCheck::Valid);
    let content = verified.content.unwrap();
    assert!(content.starts_with(b"Content-Type: text/plain"));
    assert!(content.windows(5).any(|w| w == b"Hello"));
    // An opaque signed-data is not something to decrypt.
    assert_eq!(
        decrypt(&cms, &[], &TestKeyOps::new()).err(),
        Some(DecryptError::SignedData)
    );
}

#[test]
fn a_detached_signature_read_as_opaque_is_malformed() {
    let (_, signature) = detached(&message("signed-trusted.eml"));
    assert_eq!(
        verify_opaque(&signature).err(),
        Some(VerifyError::Malformed)
    );
}

/// The signed-data's fields, to rebuild a hostile variant.
fn signed_fields(cms: &[u8]) -> Vec<Any> {
    let info = cms::content_info::ContentInfo::from_der(cms).unwrap();
    Vec::<Any>::from_der(&info.content.to_der().unwrap()).unwrap()
}

fn rebuild(fields: &[Vec<u8>]) -> Vec<u8> {
    // id-signedData
    let oid = [
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02,
    ];
    let signed = tlv(0x30, &fields.concat());
    tlv(0x30, &[&oid[..], &tlv(0xa0, &signed)].concat())
}

/// The signed-data with its signerInfos SET replaced by `count` copies of its first signer,
/// and its certificates `[0]` by `certs` (`None` drops the field).
fn with_signers_and_certs(cms: &[u8], count: usize, certs: Option<Vec<Vec<u8>>>) -> Vec<u8> {
    let fields = signed_fields(cms);
    let mut out = Vec::new();
    for field in &fields {
        if field.tag() == Tag::Set && out.len() > 1 {
            let first = Vec::<Any>::from_der(&tlv(0x30, field.value())).unwrap()[0]
                .to_der()
                .unwrap();
            out.push(tlv(0x31, &first.repeat(count)));
        } else if field.tag().octet() == 0xa0 {
            if let Some(certs) = &certs {
                out.push(tlv(0xa0, &certs.concat()));
            }
        } else {
            out.push(field.to_der().unwrap());
        }
    }
    rebuild(&out)
}

#[test]
fn only_the_first_signers_are_checked_and_a_flood_is_over_limit() {
    let (content, signature) = detached(&message("signed-trusted.eml"));
    let bob = cert("bob").der;
    let ten = with_signers_and_certs(&signature, 10, Some(vec![bob.clone()]));
    let verified = verify_detached(&ten, &content).unwrap();
    assert_eq!(verified.signers.len(), MAX_CHECKED_SIGNERS);
    assert!(verified
        .signers
        .iter()
        .all(|s| s.check == SignerCheck::Valid));
    let hundred = with_signers_and_certs(&signature, 100, Some(vec![bob.clone()]));
    assert_eq!(
        verify_detached(&hundred, &content).err(),
        Some(VerifyError::OverLimit)
    );
    let flood = with_signers_and_certs(&signature, 1, Some(vec![bob; 10_000]));
    assert_eq!(
        verify_detached(&flood, &content).err(),
        Some(VerifyError::OverLimit)
    );
}

/// The signed-data with `junk` put before its signerInfos.
fn with_junk_signer_first(cms: &[u8], junk: &[u8]) -> Vec<u8> {
    let fields = signed_fields(cms);
    let last = fields.len() - 1;
    let mut out = Vec::new();
    for (i, field) in fields.iter().enumerate() {
        // signerInfos is signed-data's last field.
        if i == last {
            assert_eq!(field.tag(), Tag::Set);
            out.push(tlv(0x31, &[junk, field.value()].concat()));
        } else {
            out.push(field.to_der().unwrap());
        }
    }
    rebuild(&out)
}

#[test]
fn an_unreadable_signer_never_hides_the_others() {
    let (content, signature) = detached(&message("signed-trusted.eml"));
    // A SEQUENCE that is no SignerInfo, first in the SET.
    let junked = with_junk_signer_first(&signature, &tlv(0x30, &[0x02, 0x01, 0x01]));
    let checks = |content: &[u8]| -> Vec<SignerCheck> {
        verify_detached(&junked, content)
            .unwrap()
            .signers
            .iter()
            .map(|s| s.check)
            .collect()
    };
    assert_eq!(
        checks(&content),
        [SignerCheck::Unreadable, SignerCheck::Valid]
    );
    let mut changed = content.clone();
    changed.extend_from_slice(b" ");
    assert_eq!(
        checks(&changed),
        [SignerCheck::Unreadable, SignerCheck::Bad]
    );
}

#[test]
fn a_signer_whose_certificate_is_absent_is_unknown() {
    let (content, signature) = detached(&message("signed-trusted.eml"));
    let none = with_signers_and_certs(&signature, 1, None);
    let verified = verify_detached(&none, &content).unwrap();
    assert_eq!(verified.signers[0].check, SignerCheck::UnknownSigner);
    assert!(verified.signers[0].certificate.is_none());
    // Another certificate in its place: still unknown, never borrowed.
    let other = with_signers_and_certs(&signature, 1, Some(vec![cert("dave").der]));
    assert_eq!(
        verify_detached(&other, &content).unwrap().signers[0].check,
        SignerCheck::UnknownSigner
    );
}

fn replace_first(haystack: &mut [u8], from: &[u8], to: &[u8]) {
    assert_eq!(from.len(), to.len());
    let at = haystack
        .windows(from.len())
        .position(|w| w == from)
        .expect("pattern present");
    haystack[at..at + to.len()].copy_from_slice(to);
}

#[test]
fn a_certificate_substituted_for_the_one_ess_names_is_bad() {
    // alice-reissued holds alice's key under another serial: without ESS, swapping it in (and
    // the signer's serial with it) would still verify. ESS signingCertificateV2 names the
    // original, so the swap is caught.
    let mut cms = message("signed-cades-alice.der");
    assert_eq!(
        verify_opaque(&cms).unwrap().signers[0].check,
        SignerCheck::Valid
    );
    let original = cert("alice").der;
    let reissued = cert("alice-reissued").der;
    assert_eq!(original.len(), reissued.len(), "regenerate the fixtures");
    replace_first(&mut cms, &original, &reissued);
    replace_first(
        &mut cms,
        &[0x02, 0x03, 0x0a, 0x11, 0xce],
        &[0x02, 0x03, 0x0a, 0x11, 0xcf],
    );
    let verified = verify_opaque(&cms).unwrap();
    assert_eq!(
        verified.signers[0].certificate.as_ref().unwrap().der,
        reissued
    );
    assert_eq!(verified.signers[0].check, SignerCheck::Bad);
}

// ---- Decryption ----

fn import(store: &TestKeyOps, alias: &str, file: &str) {
    let contents = pkcs12::parse(&message(file), PASSWORD).unwrap();
    store
        .import_private_key(
            alias,
            contents.key.algorithm(),
            contents.key.pkcs8_der(),
            std::slice::from_ref(&contents.leaf.der),
        )
        .unwrap();
}

fn alice_store() -> TestKeyOps {
    let store = TestKeyOps::new();
    import(&store, "alice", "alice.p12");
    store
}

fn open(name: &str, own: &[OwnKey<'_>], ops: &dyn SmimeKeyOps) -> Result<Vec<u8>, DecryptError> {
    let cms = pkcs7_mime(&message(&format!("{name}.eml")));
    decrypt(&cms, own, ops).map(|d| d.content.to_vec())
}

#[test]
fn every_enveloped_fixture_decrypts_to_what_openssl_decrypts() {
    let ops = alice_store();
    let alice = cert("alice");
    let own = [OwnKey {
        certificate: &alice,
        alias: "alice",
    }];
    for name in [
        "enveloped-cbc",
        "enveloped-aes128",
        "enveloped-ski",
        "enveloped-oaep",
        "enveloped-oaep-sha256",
        "enveloped-stream",
        "enveloped-two-recipients",
        "enveloped-signed-inside",
    ] {
        let cms = pkcs7_mime(&message(&format!("{name}.eml")));
        let decrypted = decrypt(&cms, &own, &ops).unwrap();
        assert!(!decrypted.authenticated, "{name}: CBC has no integrity");
        assert_eq!(*decrypted.content, expected(name), "{name}");
    }
    for name in ["auth-enveloped-gcm", "auth-enveloped-gcm-signed-inside"] {
        let cms = pkcs7_mime(&message(&format!("{name}.eml")));
        let decrypted = decrypt(&cms, &own, &ops).unwrap();
        assert!(decrypted.authenticated, "{name}");
        assert_eq!(*decrypted.content, expected(name), "{name}");
    }
}

#[test]
fn what_cannot_be_decrypted_says_why() {
    let ops = alice_store();
    let alice = cert("alice");
    let own = [OwnKey {
        certificate: &alice,
        alias: "alice",
    }];
    assert_eq!(
        open("enveloped-for-dave", &own, &ops),
        Err(DecryptError::NotARecipient)
    );
    assert_eq!(
        open("enveloped-des3", &own, &ops),
        Err(DecryptError::Unsupported)
    );
    let compressed = pkcs7_mime(&message("compressed.eml"));
    assert_eq!(
        decrypt(&compressed, &own, &ops).err(),
        Some(DecryptError::Unsupported)
    );
    // Encrypted to carol (P-256, key agreement): another person's to alice...
    assert_eq!(
        open("enveloped-ec", &own, &ops),
        Err(DecryptError::NotARecipient)
    );
    // ...and unsupported to carol herself.
    let carol_ops = TestKeyOps::new();
    import(&carol_ops, "carol", "carol.p12");
    let carol = cert("carol");
    let carol_own = [OwnKey {
        certificate: &carol,
        alias: "carol",
    }];
    assert_eq!(
        open("enveloped-ec", &carol_own, &carol_ops),
        Err(DecryptError::Unsupported)
    );
    // No own certificate at all.
    assert_eq!(
        open("enveloped-cbc", &[], &ops),
        Err(DecryptError::NotARecipient)
    );
}

/// `cms`, an enveloped-data, with `extra` added to its recipientInfos (first, as DER orders a
/// shorter SET member first), or with only `extra` when `keep` is false.
fn with_recipient(cms: &[u8], extra: &[u8], keep: bool) -> Vec<u8> {
    let info = cms::content_info::ContentInfo::from_der(cms).unwrap();
    let fields = Vec::<Any>::from_der(&info.content.to_der().unwrap()).unwrap();
    let mut out = Vec::new();
    for field in &fields {
        if field.tag() == Tag::Set {
            let mut members = extra.to_vec();
            if keep {
                members.extend_from_slice(field.value());
            }
            out.push(tlv(0x31, &members));
        } else {
            out.push(field.to_der().unwrap());
        }
    }
    // id-envelopedData
    let oid = [
        0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x03,
    ];
    let enveloped = tlv(0x30, &out.concat());
    tlv(0x30, &[&oid[..], &tlv(0xa0, &enveloped)].concat())
}

#[test]
fn someone_elses_unreadable_recipient_info_never_stops_ours() {
    let ops = alice_store();
    let alice = cert("alice");
    let own = [OwnKey {
        certificate: &alice,
        alias: "alice",
    }];
    let cms = pkcs7_mime(&message("enveloped-cbc.eml"));
    // A SEQUENCE that is no KeyTransRecipientInfo.
    let garbage = tlv(0x30, &[0x02, 0x01, 0x00]);
    let both = with_recipient(&cms, &garbage, true);
    assert_eq!(
        *decrypt(&both, &own, &ops).unwrap().content,
        expected("enveloped-cbc")
    );
    let only = with_recipient(&cms, &garbage, false);
    assert_eq!(
        decrypt(&only, &own, &ops).err(),
        Some(DecryptError::Malformed)
    );
}

#[test]
fn only_signed_data_is_signed_data() {
    let opaque = opaque_fixture();
    assert!(is_signed_data(&opaque));
    assert!(!is_signed_data(&pkcs7_mime(&message("enveloped-cbc.eml"))));
    assert!(!is_signed_data(b"not CMS"));
    assert!(!is_signed_data(&[]));
}

#[test]
fn a_missing_key_is_keys_unavailable() {
    let alice = cert("alice");
    let own = [OwnKey {
        certificate: &alice,
        alias: "alice",
    }];
    // The certificate came over (device transfer), the key didn't.
    assert_eq!(
        open("enveloped-cbc", &own, &TestKeyOps::new()),
        Err(DecryptError::KeysUnavailable)
    );
}

/// The keystore answering one fixed way, to check each state is reported as specified.
struct Answering(Result<Zeroizing<Vec<u8>>, KeyOpsError>);

impl SmimeKeyOps for Answering {
    fn sign(&self, _: &str, _: SignatureAlgorithm, _: &[u8]) -> Result<Vec<u8>, KeyOpsError> {
        Err(KeyOpsError::Unsupported)
    }
    fn decrypt_key_transport(
        &self,
        _: &str,
        _: KeyTransport,
        _: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, KeyOpsError> {
        self.0.clone()
    }
    fn has_key(&self, _: &str) -> bool {
        true
    }
}

#[test]
fn keystore_states_map_one_to_one_and_unwrap_failures_look_like_bad_content() {
    let alice = cert("alice");
    let own = [OwnKey {
        certificate: &alice,
        alias: "alice",
    }];
    let cases = [
        (
            Err(KeyOpsError::AliasMissing),
            DecryptError::KeysUnavailable,
        ),
        (Err(KeyOpsError::Invalidated), DecryptError::KeysUnavailable),
        (
            Err(KeyOpsError::AuthenticationRequired),
            DecryptError::AuthenticationRequired,
        ),
        (
            Err(KeyOpsError::Failed { reason: "padding" }),
            DecryptError::Malformed,
        ),
        (Err(KeyOpsError::Unsupported), DecryptError::Malformed),
        // A wrong-length key, all zero, or short: never used, never told apart.
        (Ok(Zeroizing::new(vec![0; 32])), DecryptError::Malformed),
        (Ok(Zeroizing::new(vec![1; 7])), DecryptError::Malformed),
    ];
    for (answer, want) in cases {
        let ops = Answering(answer.clone());
        assert_eq!(open("enveloped-cbc", &own, &ops), Err(want), "{answer:?}");
    }
    // GCM: an unwrap failure is an integrity failure, like a flipped tag.
    let ops = Answering(Err(KeyOpsError::Failed { reason: "padding" }));
    assert_eq!(
        open("auth-enveloped-gcm", &own, &ops),
        Err(DecryptError::NotIntegrityProtected)
    );
}

/// The wrapped key's position: the OCTET STRING of 256 bytes (RSA-2048) inside the
/// recipientInfos.
fn wrapped_key_offset(cms: &[u8]) -> usize {
    cms.windows(4)
        .position(|w| w == [0x04, 0x82, 0x01, 0x00])
        .expect("a 2048-bit wrapped key")
        + 4
}

#[test]
fn a_corrupted_wrapped_key_and_a_corrupted_ciphertext_fail_identically() {
    let ops = alice_store();
    let alice = cert("alice");
    let own = [OwnKey {
        certificate: &alice,
        alias: "alice",
    }];
    let cms = pkcs7_mime(&message("enveloped-cbc.eml"));
    let mut bad_key = cms.clone();
    let at = wrapped_key_offset(&bad_key) + 10;
    bad_key[at] ^= 0x01;
    let mut bad_padding = cms.clone();
    let last = bad_padding.len() - 1;
    bad_padding[last] ^= 0x01;
    let key_error = decrypt(&bad_key, &own, &ops).err();
    let content_error = decrypt(&bad_padding, &own, &ops).err();
    assert_eq!(key_error, Some(DecryptError::Malformed));
    assert_eq!(key_error, content_error);
}

#[test]
fn a_flipped_gcm_tag_or_ciphertext_bit_is_not_integrity_protected() {
    let ops = alice_store();
    let alice = cert("alice");
    let own = [OwnKey {
        certificate: &alice,
        alias: "alice",
    }];
    let cms = pkcs7_mime(&message("auth-enveloped-gcm.eml"));
    // The mac is the last element: its last byte is the message's last byte.
    let mut tag = cms.clone();
    let last = tag.len() - 1;
    tag[last] ^= 0x01;
    assert_eq!(
        decrypt(&tag, &own, &ops).err(),
        Some(DecryptError::NotIntegrityProtected)
    );
    let mut body = cms.clone();
    let middle = body.len() - 40;
    body[middle] ^= 0x80;
    assert_eq!(
        decrypt(&body, &own, &ops).err(),
        Some(DecryptError::NotIntegrityProtected)
    );
}

#[test]
fn a_cbc_gadget_decrypts_without_any_integrity_claim() {
    // EFAIL's CBC gadget: flipping a ciphertext block garbles that block and flips the same bits
    // of the next one. Here the padding stays intact, so it decrypts: `authenticated` is false,
    // which is what tells the core to show it as text only.
    let ops = alice_store();
    let alice = cert("alice");
    let own = [OwnKey {
        certificate: &alice,
        alias: "alice",
    }];
    let mut cms = pkcs7_mime(&message("enveloped-cbc.eml"));
    let at = cms.len() - 48;
    cms[at] ^= 0x20;
    let decrypted = decrypt(&cms, &own, &ops).unwrap();
    assert!(!decrypted.authenticated);
    assert_ne!(*decrypted.content, expected("enveloped-cbc"));
}

fn opaque_fixture() -> Vec<u8> {
    pkcs7_mime(&message("signed-opaque-stream.eml"))
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, ..ProptestConfig::default() })]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..2048)) {
        let _ = verify_opaque(&bytes);
        let _ = verify_detached(&bytes, b"content");
        let _ = decrypt(&bytes, &[], &TestKeyOps::new());
    }

}

proptest! {
    // Each case unwraps three RSA keys in a debug build: fewer cases, still every region.
    #![proptest_config(ProptestConfig { cases: 32, ..ProptestConfig::default() })]

    #[test]
    fn a_flipped_bit_anywhere_never_panics(at in any::<prop::sample::Index>(), bit in 0u8..8) {
        let ops = alice_store();
        let alice = cert("alice");
        let own = [OwnKey { certificate: &alice, alias: "alice" }];
        for name in ["enveloped-cbc", "auth-enveloped-gcm", "enveloped-stream"] {
            let mut cms = pkcs7_mime(&message(&format!("{name}.eml")));
            let i = at.index(cms.len());
            cms[i] ^= 1 << bit;
            let _ = decrypt(&cms, &own, &ops);
        }
        let mut cms = opaque_fixture();
        let i = at.index(cms.len());
        cms[i] ^= 1 << bit;
        let _ = verify_opaque(&cms);
    }

    #[test]
    fn a_flipped_bit_in_the_signed_content_or_signature_is_never_valid(
        at in any::<prop::sample::Index>(),
        bit in 0u8..8,
        in_signature in any::<bool>(),
    ) {
        let (mut content, mut signature) = detached(&message("signed-trusted.eml"));
        if in_signature {
            // The SignerInfo's signature value: the last 256 bytes (RSA-2048, no unsigned
            // attributes).
            let len = signature.len();
            let i = len - 256 + at.index(256);
            signature[i] ^= 1 << bit;
        } else {
            let i = at.index(content.len());
            content[i] ^= 1 << bit;
        }
        if let Ok(v) = verify_detached(&signature, &content) {
            for s in v.signers {
                prop_assert!(s.check != SignerCheck::Valid && s.check != SignerCheck::WeakHash);
            }
        }
    }
}
