//! The ESS signing-certificate attributes (RFC 2634 §5.4, RFC 5035 §3): a signed hash of the
//! certificate the signer meant, so a certificate swapped in for it (same key, other name or
//! issuer) fails the check instead of borrowing the signature.

use der::asn1::ObjectIdentifier;
use der::{Any, Tag, Tagged};
use spki::AlgorithmIdentifierOwned;

use crate::cms::members;
use crate::digest::Hash;

/// id-aa-signingCertificate (RFC 2634 §5.4): ESSCertID hashes are SHA-1.
pub(crate) const SIGNING_CERTIFICATE: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.2.12");
/// id-aa-signingCertificateV2 (RFC 5035 §3).
pub(crate) const SIGNING_CERTIFICATE_V2: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.2.47");

/// Whether the first ESSCertID(v2) of a signing-certificate attribute value names `certificate`
/// (DER). `v2` selects the attribute's form. An unreadable value or an unsupported hash is a
/// mismatch: the signer asked for a check, and a check that can't run doesn't pass.
///
/// ```text
/// SigningCertificateV2 ::= SEQUENCE { certs SEQUENCE OF ESSCertIDv2, policies ... OPTIONAL }
/// ESSCertIDv2 ::= SEQUENCE { hashAlgorithm AlgorithmIdentifier DEFAULT {id-sha256},
///                            certHash OCTET STRING, issuerSerial IssuerSerial OPTIONAL }
/// SigningCertificate ::= SEQUENCE { certs SEQUENCE OF ESSCertID, policies ... OPTIONAL }
/// ESSCertID ::= SEQUENCE { certHash OCTET STRING (SHA-1), issuerSerial IssuerSerial OPTIONAL }
/// ```
pub(crate) fn names_certificate(value: &Any, v2: bool, certificate: &[u8]) -> bool {
    first_cert_hash(value, v2).is_some_and(|(hash, expected)| {
        let actual = hash.digest(certificate);
        actual.len() == expected.len() && actual == expected
    })
}

fn first_cert_hash(value: &Any, v2: bool) -> Option<(Hash, Vec<u8>)> {
    if value.tag() != Tag::Sequence {
        return None;
    }
    let outer = members(value).ok()?;
    let certs = outer.first()?;
    if certs.tag() != Tag::Sequence {
        return None;
    }
    let ids = members(certs).ok()?;
    let id = ids.first()?;
    if id.tag() != Tag::Sequence {
        return None;
    }
    let fields = members(id).ok()?;
    let mut fields = fields.iter();
    let mut next = fields.next()?;
    let mut hash = if v2 { Hash::Sha256 } else { Hash::Sha1 };
    if v2 && next.tag() == Tag::Sequence {
        let algorithm = next.decode_as::<AlgorithmIdentifierOwned>().ok()?;
        hash = Hash::from_oid(&algorithm.oid)?;
        next = fields.next()?;
    }
    if next.tag() != Tag::OctetString {
        return None;
    }
    Some((hash, next.value().to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use der::Decode;

    fn any(bytes: &[u8]) -> Any {
        match Any::from_der(bytes) {
            Ok(a) => a,
            Err(e) => panic!("test input: {e}"),
        }
    }

    #[test]
    fn a_v2_value_with_the_default_hash_names_its_certificate() {
        let certificate = b"not really a certificate";
        let hash = Hash::Sha256.digest(certificate);
        // SEQUENCE { SEQUENCE { SEQUENCE { OCTET STRING hash } } }
        let mut value = vec![0x30, 0x26, 0x30, 0x24, 0x30, 0x22, 0x04, 0x20];
        value.extend_from_slice(&hash);
        assert!(names_certificate(&any(&value), true, certificate));
        assert!(!names_certificate(
            &any(&value),
            true,
            b"another certificate"
        ));
        // Read as a v1 value, the hash is SHA-1's: a mismatch.
        assert!(!names_certificate(&any(&value), false, certificate));
    }

    #[test]
    fn unreadable_values_never_match() {
        for value in [
            &[0x05, 0x00][..],
            &[0x30, 0x00],
            &[0x30, 0x02, 0x30, 0x00],
            &[0x30, 0x04, 0x30, 0x02, 0x30, 0x00],
            &[0x30, 0x06, 0x30, 0x04, 0x30, 0x02, 0x05, 0x00],
        ] {
            assert!(!names_certificate(&any(value), true, b""), "{value:02x?}");
        }
    }
}
