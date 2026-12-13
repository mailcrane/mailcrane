//! CMS structure of the OpenSSL-made messages (`cms-*.der`, from `make-fixtures.sh`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::fixture;
use mailcrane_smime::{
    parse_certificate, parse_content_info, CmsContent, CmsError, CmsIdentifier, RecipientKind,
};

const ID_DATA: &str = "1.2.840.113549.1.7.1";
const SHA256: &str = "2.16.840.1.101.3.4.2.1";
const AES256_CBC: &str = "2.16.840.1.101.3.4.1.42";
const RSA_ENCRYPTION: &str = "1.2.840.113549.1.1.1";
const RSAES_OAEP: &str = "1.2.840.113549.1.1.7";

fn signed(name: &str) -> mailcrane_smime::SignedSummary {
    match parse_content_info(&fixture(name)).unwrap() {
        CmsContent::Signed(s) => s,
        other => panic!("{name}: {other:?}"),
    }
}

fn enveloped(name: &str) -> mailcrane_smime::EnvelopedSummary {
    match parse_content_info(&fixture(name)).unwrap() {
        CmsContent::Enveloped(e) => e,
        other => panic!("{name}: {other:?}"),
    }
}

fn alice_id() -> CmsIdentifier {
    let alice = parse_certificate(&fixture("alice.der")).unwrap();
    CmsIdentifier::IssuerAndSerial {
        issuer: alice.issuer_der,
        serial: alice.serial,
    }
}

#[test]
fn opaque_signed_data_names_alice_and_carries_both_certificates() {
    let s = signed("cms-signed-opaque.der");
    assert_eq!(s.content_type, ID_DATA);
    assert!(!s.detached);
    assert_eq!(s.digest_algorithms, [SHA256]);
    // OpenSSL writes the SET OF in DER order, so compare as a set.
    let mut certificates = s.certificates.clone();
    certificates.sort();
    let mut expected = vec![fixture("alice.der"), fixture("ca.der")];
    expected.sort();
    assert_eq!(certificates, expected);
    assert_eq!(s.signers.len(), 1);
    let signer = &s.signers[0];
    assert_eq!(signer.id, alice_id());
    assert_eq!(signer.digest_algorithm, SHA256);
    assert!(signer.has_signed_attributes);
    let caps = signer
        .smime_capabilities
        .as_ref()
        .expect("OpenSSL sends SMIMECapabilities");
    assert!(caps.iter().any(|c| c.oid == AES256_CBC), "{caps:?}");
}

#[test]
fn streamed_ber_signed_data_reads_like_the_der_one() {
    let der = signed("cms-signed-opaque.der");
    let ber = signed("cms-signed-stream.der");
    assert_eq!(ber.certificates, der.certificates);
    assert_eq!(ber.signers.len(), 1);
    assert_eq!(ber.signers[0].id, der.signers[0].id);
    assert!(!ber.detached);
}

#[test]
fn detached_signed_data_has_no_content() {
    let s = signed("cms-signed-detached.der");
    assert!(s.detached);
    assert_eq!(s.certificates, [fixture("alice.der")]);
}

#[test]
fn an_ec_signer_named_by_key_id_matches_its_certificate() {
    let s = signed("cms-signed-ec-keyid.der");
    let carol = parse_certificate(&fixture("carol.der")).unwrap();
    assert_eq!(
        s.signers[0].id,
        CmsIdentifier::SubjectKeyId(carol.subject_key_id.unwrap())
    );
    assert_eq!(s.signers[0].signature_algorithm, "1.2.840.10045.4.3.2");
}

#[test]
fn enveloped_data_names_alice_as_a_key_transport_recipient() {
    for name in ["cms-enveloped.der", "cms-enveloped-stream.der"] {
        let e = enveloped(name);
        assert_eq!(e.content_encryption_algorithm, AES256_CBC, "{name}");
        assert_eq!(e.recipients.len(), 1, "{name}");
        let r = &e.recipients[0];
        assert_eq!(r.kind, RecipientKind::KeyTransport);
        assert_eq!(r.ids, [alice_id()]);
        assert_eq!(r.key_encryption_algorithm.as_deref(), Some(RSA_ENCRYPTION));
        assert_eq!(r.encrypted_key.as_ref().map(Vec::len), Some(256), "{name}");
    }
    let oaep = enveloped("cms-enveloped-oaep.der");
    assert_eq!(
        oaep.recipients[0].key_encryption_algorithm.as_deref(),
        Some(RSAES_OAEP)
    );
}

#[test]
fn auth_enveloped_and_compressed_are_recognised() {
    assert_eq!(
        parse_content_info(&fixture("cms-auth-enveloped.der")).unwrap(),
        CmsContent::AuthEnveloped
    );
    let compressed = common::dir().join("cms-compressed.der");
    if compressed.exists() {
        assert_eq!(
            parse_content_info(&fixture("cms-compressed.der")).unwrap(),
            CmsContent::Compressed
        );
    }
}

#[test]
fn a_certificate_is_not_a_cms_message() {
    assert!(parse_content_info(&fixture("alice.der")).is_err());
}

/// One DER element: its (one-byte) tag and its contents.
type Element = (u8, Vec<u8>);

fn read_der(mut bytes: &[u8]) -> Vec<Element> {
    let mut out = Vec::new();
    while let [tag, first, rest @ ..] = bytes {
        let (len, rest) = if *first < 0x80 {
            (usize::from(*first), rest)
        } else {
            let n = usize::from(first & 0x7f);
            let len = rest[..n].iter().fold(0, |l, b| l * 256 + usize::from(*b));
            (len, &rest[n..])
        };
        out.push((*tag, rest[..len].to_vec()));
        bytes = &rest[len..];
    }
    out
}

fn write_der(tag: u8, contents: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = contents.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes: Vec<u8> = len
            .to_be_bytes()
            .into_iter()
            .skip_while(|b| *b == 0)
            .collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(contents);
    out
}

fn write_all(elements: &[Element]) -> Vec<u8> {
    elements
        .iter()
        .flat_map(|(t, c)| write_der(*t, c))
        .collect()
}

/// Rewrites the fields of a ContentInfo's content (the SignedData or EnvelopedData SEQUENCE).
fn edit_fields(message: &[u8], edit: impl FnOnce(&mut Vec<Element>)) -> Vec<u8> {
    let info = read_der(message);
    let mut info = read_der(&info[0].1);
    let content = read_der(&info[1].1);
    let mut fields = read_der(&content[0].1);
    edit(&mut fields);
    info[1].1 = write_der(0x30, &write_all(&fields));
    write_der(0x30, &write_all(&info))
}

/// Repeats the first member of the constructed field tagged `tag` until it has `count`.
fn repeat_member(fields: &mut [Element], tag: u8, count: usize) {
    let field = fields.iter_mut().find(|(t, _)| *t == tag).unwrap();
    let first = read_der(&field.1)[0].clone();
    let mut members = read_der(&field.1);
    while members.len() < count {
        members.push(first.clone());
    }
    field.1 = write_all(&members);
}

/// #2146 self-review: `cms`'s SignedData refused a certificate sent twice (an exact duplicate in
/// a SET OF), and sorted the set before the certificate cap could run.
#[test]
fn a_certificate_sent_twice_is_read() {
    let message = edit_fields(&fixture("cms-signed-opaque.der"), |fields| {
        repeat_member(fields, 0xa0, 3)
    });
    let CmsContent::Signed(s) = parse_content_info(&message).unwrap() else {
        panic!("not signed");
    };
    assert_eq!(s.certificates.len(), 3);
    assert_eq!(s.certificates[0], s.certificates[2]);
    assert_eq!(s.signers.len(), 1);
    assert_eq!(s.digest_algorithms, [SHA256]);
    let message = edit_fields(&fixture("cms-signed-opaque.der"), |fields| {
        repeat_member(fields, 0xa0, 17)
    });
    assert_eq!(
        parse_content_info(&message),
        Err(CmsError::TooManyCertificates)
    );
}

#[test]
fn signers_and_their_attributes_are_counted_before_they_are_decoded() {
    let message = edit_fields(&fixture("cms-signed-opaque.der"), |fields| {
        let last = fields.len() - 1;
        repeat_member(&mut fields[last..], 0x31, 17);
    });
    assert_eq!(parse_content_info(&message), Err(CmsError::TooManySigners));
    let message = edit_fields(&fixture("cms-signed-opaque.der"), |fields| {
        let infos = fields.last_mut().unwrap();
        let mut signers = read_der(&infos.1);
        let mut signer = read_der(&signers[0].1);
        repeat_member(&mut signer, 0xa0, 65);
        signers[0].1 = write_all(&signer);
        infos.1 = write_all(&signers);
    });
    assert_eq!(
        parse_content_info(&message),
        Err(CmsError::TooManyAttributes)
    );
}

#[test]
fn recipients_are_read_one_by_one_and_counted() {
    let message = edit_fields(&fixture("cms-enveloped.der"), |fields| {
        repeat_member(fields, 0x31, 2)
    });
    let CmsContent::Enveloped(e) = parse_content_info(&message).unwrap() else {
        panic!("not enveloped");
    };
    assert_eq!(e.recipients.len(), 2);
    assert_eq!(e.recipients[1].ids, [alice_id()]);
    let message = edit_fields(&fixture("cms-enveloped.der"), |fields| {
        repeat_member(fields, 0x31, 257)
    });
    assert_eq!(
        parse_content_info(&message),
        Err(CmsError::TooManyRecipients)
    );
}
