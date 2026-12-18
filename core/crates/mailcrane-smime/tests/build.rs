//! The CMS builders (#668) end to end with the test key operations: a detached signature each
//! key type's certificate verifies, and envelopes each recipient's key opens. The full round
//! trip through the reading side (`verify_detached`, `decrypt`) is #2423's.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use common::{fixture, PASSWORD};
use mailcrane_smime::test_ops::TestKeyOps;
use mailcrane_smime::{
    build_enveloped, build_signed_detached, parse_certificate, parse_content_info, pkcs12,
    CertInfo, CmsBuildError, CmsContent, ContentCipher, EnvelopeRecipient, KeyOpsError,
    KeyTransport, SmimeKeyOps, SmimeKeyStore,
};
use rsa::pkcs1::DecodeRsaPublicKey;
use sha2::{Digest, Sha256, Sha384};

const CONTENT: &[u8] = b"Content-Type: text/plain\r\n\r\nHello from example.org\r\n";
/// 1 December 2026, 00:00 UTC.
const NOW: i64 = 1_796_083_200;

fn import(store: &TestKeyOps, alias: &str, file: &str) -> CertInfo {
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
    parse_certificate(&contents.leaf.der).unwrap()
}

/// One DER element: its tag, its contents and the whole encoding.
#[derive(Clone, Copy)]
struct Tlv<'a> {
    tag: u8,
    contents: &'a [u8],
    whole: &'a [u8],
}

fn read(input: &[u8]) -> (Tlv<'_>, &[u8]) {
    let tag = input[0];
    let (len, header) = match input[1] {
        n if n < 0x80 => (usize::from(n), 2),
        n => {
            let count = usize::from(n & 0x7F);
            let len = input[2..2 + count]
                .iter()
                .fold(0usize, |a, b| (a << 8) | usize::from(*b));
            (len, 2 + count)
        }
    };
    let end = header + len;
    (
        Tlv {
            tag,
            contents: &input[header..end],
            whole: &input[..end],
        },
        &input[end..],
    )
}

fn children(input: &[u8]) -> Vec<Tlv<'_>> {
    let mut out = Vec::new();
    let mut rest = input;
    while !rest.is_empty() {
        let (t, r) = read(rest);
        out.push(t);
        rest = r;
    }
    out
}

/// The content of a ContentInfo: its type's OID contents and the inner SEQUENCE's children.
fn content_info(der: &[u8]) -> (Vec<u8>, Vec<Tlv<'_>>) {
    let (outer, rest) = read(der);
    assert!(rest.is_empty());
    let parts = children(outer.contents);
    assert_eq!(parts[1].tag, 0xA0);
    let (inner, _) = read(parts[1].contents);
    (parts[0].contents.to_vec(), children(inner.contents))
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

/// Each signed attribute as its type's OID content octets and its values' encoding.
type Attributes = Vec<(Vec<u8>, Vec<u8>)>;

/// The signed attributes as hashed (re-tagged SET OF), the signature, and the attributes.
fn signer_info(der: &[u8]) -> (Vec<u8>, Vec<u8>, Attributes) {
    let (_, signed) = content_info(der);
    // version, digestAlgorithms, encapContentInfo, [0] certificates, signerInfos.
    assert_eq!(signed.len(), 5);
    let encap = children(signed[2].contents);
    assert_eq!(encap.len(), 1, "detached: no eContent");
    let signers = children(signed[4].contents);
    assert_eq!(signers.len(), 1);
    let info = children(signers[0].contents);
    assert_eq!(info[3].tag, 0xA0);
    let mut hashed = info[3].whole.to_vec();
    hashed[0] = 0x31;
    let attributes = children(info[3].contents)
        .into_iter()
        .map(|a| {
            let p = children(a.contents);
            (p[0].contents.to_vec(), p[1].contents.to_vec())
        })
        .collect();
    (hashed, info[5].contents.to_vec(), attributes)
}

fn message_digest(attributes: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    // 1.2.840.113549.1.9.4
    let oid = [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x04];
    let (_, values) = attributes.iter().find(|(o, _)| o == &oid).unwrap();
    let (octets, _) = read(values);
    assert_eq!(octets.tag, 0x04);
    octets.contents.to_vec()
}

#[test]
fn an_rsa_signature_verifies_against_the_certificate() {
    let keys = TestKeyOps::new();
    let alice = import(&keys, "alice", "alice-pbes2-aes.p12");
    let signed = build_signed_detached(CONTENT, &alice, &[], "alice", &keys, NOW).unwrap();
    assert_eq!(signed.micalg, "sha-256");
    let (hashed, signature, attributes) = signer_info(&signed.der);
    assert_eq!(
        message_digest(&attributes),
        Sha256::digest(CONTENT).to_vec()
    );
    assert_eq!(attributes.len(), 5);
    let public = rsa::RsaPublicKey::from_pkcs1_der(&spki_key(&alice.der)).unwrap();
    public
        .verify(
            rsa::Pkcs1v15Sign::new::<Sha256>(),
            &Sha256::digest(&hashed),
            &signature,
        )
        .unwrap();

    // The reading side classifies it as a detached signature carrying alice's certificate.
    let CmsContent::Signed(summary) = parse_content_info(&signed.der).unwrap() else {
        panic!("not signed-data");
    };
    assert!(summary.detached);
    assert_eq!(summary.certificates, std::slice::from_ref(&alice.der));
    assert_eq!(summary.signers.len(), 1);
}

#[test]
fn a_p256_signature_verifies_against_the_certificate() {
    use p256::ecdsa::signature::hazmat::PrehashVerifier;
    let keys = TestKeyOps::new();
    let carol = import(&keys, "carol", "carol-p256.p12");
    let signed = build_signed_detached(CONTENT, &carol, &[], "carol", &keys, NOW).unwrap();
    assert_eq!(signed.micalg, "sha-256");
    let (hashed, signature, attributes) = signer_info(&signed.der);
    assert_eq!(
        message_digest(&attributes),
        Sha256::digest(CONTENT).to_vec()
    );
    let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(&spki_key(&carol.der)).unwrap();
    let signature = p256::ecdsa::Signature::from_der(&signature).unwrap();
    key.verify_prehash(&Sha256::digest(&hashed), &signature)
        .unwrap();
}

#[test]
fn a_p384_signature_uses_sha_384() {
    use p384::ecdsa::signature::hazmat::PrehashVerifier;
    let keys = TestKeyOps::new();
    let dave = import(&keys, "dave", "dave-p384.p12");
    let signed = build_signed_detached(CONTENT, &dave, &[], "dave", &keys, NOW).unwrap();
    assert_eq!(signed.micalg, "sha-384");
    let (hashed, signature, attributes) = signer_info(&signed.der);
    assert_eq!(
        message_digest(&attributes),
        Sha384::digest(CONTENT).to_vec()
    );
    let key = p384::ecdsa::VerifyingKey::from_sec1_bytes(&spki_key(&dave.der)).unwrap();
    let signature = p384::ecdsa::Signature::from_der(&signature).unwrap();
    key.verify_prehash(&Sha384::digest(&hashed), &signature)
        .unwrap();
}

#[test]
fn a_missing_key_fails_the_signature_and_builds_nothing() {
    let keys = TestKeyOps::new();
    let alice = parse_certificate(&fixture("alice.der")).unwrap();
    assert_eq!(
        build_signed_detached(CONTENT, &alice, &[], "alice", &keys, NOW).unwrap_err(),
        CmsBuildError::KeyOps(KeyOpsError::AliasMissing)
    );
}

#[test]
fn the_ca_is_not_sent_with_the_signature() {
    let keys = TestKeyOps::new();
    let alice = import(&keys, "alice", "alice-pbes2-aes.p12");
    let ca = parse_certificate(&fixture("ca.der")).unwrap();
    let signed = build_signed_detached(CONTENT, &alice, &[ca], "alice", &keys, NOW).unwrap();
    let CmsContent::Signed(summary) = parse_content_info(&signed.der).unwrap() else {
        panic!("not signed-data");
    };
    assert_eq!(summary.certificates, [alice.der]);
}

/// Opens `der` for `alias`, whose certificate is `cert`, with its key in `keys`.
fn open(der: &[u8], keys: &TestKeyOps, alias: &str, cert: &CertInfo) -> Vec<u8> {
    let (kind, parts) = content_info(der);
    let gcm = match kind.as_slice() {
        // 1.2.840.113549.1.7.3
        [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x03] => false,
        // 1.2.840.113549.1.9.16.1.23
        [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x10, 0x01, 0x17] => true,
        other => panic!("content type {other:02x?}"),
    };
    assert_eq!(parts[0].contents, [0x00], "version 0");
    let wanted_serial = cert.serial.clone();
    let mut content_key = None;
    for ktri in children(parts[1].contents) {
        let f = children(ktri.contents);
        assert_eq!(f[0].contents, [0x00], "ktri version 0");
        let rid = children(f[1].contents);
        if rid[1].contents != wanted_serial.as_slice() {
            continue;
        }
        let algorithm = children(f[2].contents);
        let transport = match algorithm[0].contents {
            // rsaEncryption
            [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01] => KeyTransport::Pkcs1v15,
            // id-RSAES-OAEP
            [0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x07] => KeyTransport::OaepSha256,
            other => panic!("key transport {other:02x?}"),
        };
        content_key = Some(
            keys.decrypt_key_transport(alias, transport, f[3].contents)
                .unwrap(),
        );
    }
    let content_key = content_key.expect("no RecipientInfo for the certificate");
    assert_eq!(content_key.len(), 32);
    let encrypted = children(parts[2].contents);
    let algorithm = children(encrypted[1].contents);
    assert_eq!(encrypted[2].tag, 0x80);
    let ciphertext = encrypted[2].contents;
    if gcm {
        use aes_gcm::aead::{Aead, KeyInit};
        let params = children(algorithm[1].contents);
        assert_eq!(params[0].contents.len(), 12);
        assert_eq!(params[1].contents, [16]);
        let mac = parts[3].contents;
        let mut sealed = ciphertext.to_vec();
        sealed.extend_from_slice(mac);
        aes_gcm::Aes256Gcm::new_from_slice(&content_key)
            .unwrap()
            .decrypt(
                aes_gcm::Nonce::from_slice(params[0].contents),
                sealed.as_slice(),
            )
            .unwrap()
    } else {
        assert_eq!(algorithm[1].contents.len(), 16);
        cbc::Decryptor::<aes::Aes256>::new_from_slices(&content_key, algorithm[1].contents)
            .unwrap()
            .decrypt_padded_vec_mut::<Pkcs7>(ciphertext)
            .unwrap()
    }
}

#[test]
fn a_cbc_envelope_opens_for_each_recipient() {
    let keys = TestKeyOps::new();
    let alice = import(&keys, "alice", "alice-pbes2-aes.p12");
    let der = build_enveloped(
        CONTENT,
        &[EnvelopeRecipient {
            certificate: &alice,
            transport: KeyTransport::Pkcs1v15,
        }],
        ContentCipher::Aes256Cbc,
    )
    .unwrap();
    assert_eq!(open(&der, &keys, "alice", &alice), CONTENT);
    let CmsContent::Enveloped(summary) = parse_content_info(&der).unwrap() else {
        panic!("not enveloped-data");
    };
    assert_eq!(summary.recipients.len(), 1);
    assert_eq!(
        summary.content_encryption_algorithm,
        "2.16.840.1.101.3.4.1.42"
    );
}

#[test]
fn a_gcm_envelope_with_oaep_opens() {
    let keys = TestKeyOps::new();
    let alice = import(&keys, "alice", "alice-pbes2-aes.p12");
    let der = build_enveloped(
        CONTENT,
        &[EnvelopeRecipient {
            certificate: &alice,
            transport: KeyTransport::OaepSha256,
        }],
        ContentCipher::Aes256Gcm,
    )
    .unwrap();
    assert_eq!(open(&der, &keys, "alice", &alice), CONTENT);
    assert_eq!(parse_content_info(&der).unwrap(), CmsContent::AuthEnveloped);
}

#[test]
fn two_envelopes_of_the_same_text_differ() {
    let alice = parse_certificate(&fixture("alice.der")).unwrap();
    let recipients = [EnvelopeRecipient {
        certificate: &alice,
        transport: KeyTransport::Pkcs1v15,
    }];
    let a = build_enveloped(CONTENT, &recipients, ContentCipher::Aes256Cbc).unwrap();
    let b = build_enveloped(CONTENT, &recipients, ContentCipher::Aes256Cbc).unwrap();
    assert_ne!(a, b, "a fresh content key and IV each time");
}

#[test]
fn an_ec_or_weak_recipient_is_refused_before_anything_is_encrypted() {
    let alice = parse_certificate(&fixture("alice.der")).unwrap();
    let carol = parse_certificate(&fixture("carol.der")).unwrap();
    let erin = parse_certificate(&fixture("erin-weak.der")).unwrap();
    let r = |c| EnvelopeRecipient {
        certificate: c,
        transport: KeyTransport::Pkcs1v15,
    };
    assert_eq!(
        build_enveloped(CONTENT, &[r(&alice), r(&carol)], ContentCipher::Aes256Cbc).unwrap_err(),
        CmsBuildError::NotEncryptable { index: 1 }
    );
    let refused = build_enveloped(CONTENT, &[r(&erin)], ContentCipher::Aes256Cbc).unwrap_err();
    assert!(
        matches!(
            refused,
            CmsBuildError::WeakKey { index: 0 } | CmsBuildError::NotEncryptable { index: 0 }
        ),
        "{refused:?}"
    );
    assert_eq!(
        build_enveloped(CONTENT, &[], ContentCipher::Aes256Cbc).unwrap_err(),
        CmsBuildError::NoRecipients
    );
}
