//! X.509 certificates (RFC 5280) as S/MIME uses them (RFC 8550, RFC 8551).
//!
//! [`parse_certificate`] reads one certificate, DER or BER, and returns what the rest of S/MIME
//! needs from it: names, serial, validity, fingerprint, the public key's algorithm and size, the
//! key usages and the e-mail addresses it claims. Nothing is trusted because it parses: whether a
//! certificate is trusted is the platform validator's call ([`crate::ChainValidator`]).

use der::asn1::{ObjectIdentifier, UintRef};
use der::{Any, Decode, Encode, Sequence, Tag, TagNumber, Tagged};
use sha2::{Digest, Sha256};
use spki::AlgorithmIdentifierOwned;
use thiserror::Error;
use x509_cert::ext::pkix::{ExtendedKeyUsage, KeyUsage as X509KeyUsage, KeyUsages};
use x509_cert::Certificate;

use crate::ber::{self, BerError};
use crate::{hex_upper, oid_string, MAX_CERT_BYTES};

const RSA_ENCRYPTION: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1");
const RSASSA_PSS: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.10");
const EC_PUBLIC_KEY: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
const SECP256R1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");
const SECP384R1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.0.34");
const ED25519: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.101.112");
const ED448: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.101.113");
/// PKCS #9 emailAddress (RFC 2985 §5.2.1), the subject attribute older certificates use.
const EMAIL_ADDRESS: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.1");
const SUBJECT_ALT_NAME: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.29.17");
const KEY_USAGE: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.29.15");
const EXTENDED_KEY_USAGE: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.29.37");
/// id-kp-emailProtection (RFC 5280 §4.2.1.12).
const EMAIL_PROTECTION: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.5.5.7.3.4");
/// anyExtendedKeyUsage (RFC 5280 §4.2.1.12).
const ANY_EXTENDED_KEY_USAGE: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.29.37.0");

/// The shortest RSA modulus Mailcrane signs or encrypts with; shorter keys still verify but are
/// flagged weak (ADR 0015, decision 5).
pub const MIN_STRONG_RSA_BITS: u32 = 2048;

/// The longest address kept from a certificate, in bytes (RFC 5321 §4.5.3.1.3 path limit).
const MAX_ADDRESS_BYTES: usize = 254;

/// Why a certificate was refused. Never carries input bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CertError {
    /// Over [`MAX_CERT_BYTES`].
    #[error("certificate over the size limit")]
    TooLarge,
    /// The BER normaliser refused it.
    #[error("certificate encoding refused: {0}")]
    Encoding(BerError),
    /// Not an X.509 certificate, or one whose fields don't decode.
    #[error("not a valid certificate")]
    Malformed,
}

/// The public key's algorithm, as far as S/MIME in this release cares (ADR 0015, decision 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublicKeyAlgorithm {
    /// RSA (rsaEncryption): sign, verify, encrypt and decrypt.
    Rsa,
    /// ECDSA on P-256: sign and verify only.
    EcdsaP256,
    /// ECDSA on P-384: sign and verify only.
    EcdsaP384,
    /// Parsed, but not used for anything in this release.
    Unsupported(UnsupportedKeyType),
}

/// A key type this release parses but never uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedKeyType {
    /// Ed25519 (RFC 8410).
    Ed25519,
    /// Ed448 (RFC 8410).
    Ed448,
    /// RSA with the PSS-only key OID (RFC 4055).
    RsaPss,
    /// An EC key on a curve other than P-256 and P-384.
    OtherCurve,
    /// Any other algorithm.
    Other,
}

/// The public key of a certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicKeyInfo {
    /// The algorithm.
    pub algorithm: PublicKeyAlgorithm,
    /// The key size in bits: the modulus for RSA, the field for EC, 0 when not known.
    pub bits: u32,
    /// An RSA key under [`MIN_STRONG_RSA_BITS`]: it verifies, but Mailcrane doesn't send with it.
    pub weak: bool,
}

/// The keyUsage extension (RFC 5280 §4.2.1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(missing_docs)]
pub struct KeyUsage {
    pub digital_signature: bool,
    pub non_repudiation: bool,
    pub key_encipherment: bool,
    pub data_encipherment: bool,
    pub key_agreement: bool,
    pub key_cert_sign: bool,
    pub crl_sign: bool,
    pub encipher_only: bool,
    pub decipher_only: bool,
}

/// One entry of an SMIMECapabilities attribute (RFC 8551 §2.5.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmimeCapability {
    /// The capability's OID, dotted.
    pub oid: String,
    /// Its parameters, DER, when present.
    pub parameters: Option<Vec<u8>>,
}

/// What S/MIME needs from one certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertInfo {
    /// The certificate, DER (BER input is normalised).
    pub der: Vec<u8>,
    /// The subject, RFC 4514 form.
    pub subject: String,
    /// The issuer, RFC 4514 form.
    pub issuer: String,
    /// The issuer, DER, to match a CMS issuerAndSerialNumber against.
    pub issuer_der: Vec<u8>,
    /// The serial number's content octets.
    pub serial: Vec<u8>,
    /// notBefore, unix seconds.
    pub not_before: i64,
    /// notAfter, unix seconds. May be before `not_before` in a broken certificate.
    pub not_after: i64,
    /// SHA-256 of [`CertInfo::der`], upper-case hex (64 characters).
    pub fingerprint: String,
    /// The public key.
    pub key: PublicKeyInfo,
    /// keyUsage; `None` when the certificate has none (every use is then allowed).
    pub key_usage: Option<KeyUsage>,
    /// extendedKeyUsage OIDs, dotted; `None` when the certificate has none.
    pub extended_key_usage: Option<Vec<String>>,
    /// The subjectKeyIdentifier, to match a CMS SubjectKeyIdentifier against.
    pub subject_key_id: Option<Vec<u8>>,
    /// The e-mail addresses it claims: SAN rfc822Name entries, then the subject's emailAddress,
    /// with the domain lower-cased and the local part as written (RFC 5280 §7.5: callers
    /// compare it as they see fit), de-duplicated, only those [`is_valid_address`] accepts.
    pub addresses: Vec<String>,
    /// Whether its key may sign S/MIME: a supported algorithm, keyUsage absent or with
    /// digitalSignature or nonRepudiation, and extendedKeyUsage absent or with emailProtection or
    /// anyExtendedKeyUsage.
    pub can_sign: bool,
    /// Whether mail may be encrypted to it: an RSA key, keyUsage absent or with keyEncipherment,
    /// and the same extendedKeyUsage rule. EC keys never (ADR 0015, decision 5).
    pub can_encrypt: bool,
}

/// RSAPublicKey (RFC 8017 §A.1.1), only to read the modulus size.
#[derive(Sequence)]
struct RsaPublicKey<'a> {
    modulus: UintRef<'a>,
    #[allow(dead_code)]
    public_exponent: UintRef<'a>,
}

/// Parses one certificate, DER or BER. See [`CertInfo`].
pub fn parse_certificate(input: &[u8]) -> Result<CertInfo, CertError> {
    if input.len() > MAX_CERT_BYTES {
        return Err(CertError::TooLarge);
    }
    let der = ber::to_der(input, &ber::Limits::new(MAX_CERT_BYTES)).map_err(|e| match e {
        BerError::TooLarge => CertError::TooLarge,
        other => CertError::Encoding(other),
    })?;
    let cert = Certificate::from_der(&der).map_err(|_| CertError::Malformed)?;
    let tbs = &cert.tbs_certificate;
    let not_before = unix(&tbs.validity.not_before)?;
    let not_after = unix(&tbs.validity.not_after)?;
    let key = public_key(&tbs.subject_public_key_info.algorithm, tbs)?;
    let mut key_usage = None;
    let mut extended_key_usage: Option<Vec<ObjectIdentifier>> = None;
    let mut subject_key_id = None;
    let mut addresses = Vec::new();
    for ext in tbs.extensions.iter().flatten() {
        let value = ext.extn_value.as_bytes();
        if ext.extn_id == KEY_USAGE && key_usage.is_none() {
            let ku = X509KeyUsage::from_der(value).map_err(|_| CertError::Malformed)?;
            key_usage = Some(usage(&ku));
        } else if ext.extn_id == EXTENDED_KEY_USAGE && extended_key_usage.is_none() {
            let eku = ExtendedKeyUsage::from_der(value).map_err(|_| CertError::Malformed)?;
            extended_key_usage = Some(eku.0);
        } else if ext.extn_id == SUBJECT_ALT_NAME {
            san_addresses(value, &mut addresses)?;
        } else if ext.extn_id == const_oid::db::rfc5280::ID_CE_SUBJECT_KEY_IDENTIFIER
            && subject_key_id.is_none()
        {
            let ski = der::asn1::OctetString::from_der(value).map_err(|_| CertError::Malformed)?;
            subject_key_id = Some(ski.as_bytes().to_vec());
        }
    }
    subject_addresses(&tbs.subject, &mut addresses);
    let eku_allows = extended_key_usage
        .as_ref()
        .is_none_or(|e| e.contains(&EMAIL_PROTECTION) || e.contains(&ANY_EXTENDED_KEY_USAGE));
    let supported = !matches!(key.algorithm, PublicKeyAlgorithm::Unsupported(_));
    let can_sign = supported
        && eku_allows
        && key_usage.is_none_or(|k| k.digital_signature || k.non_repudiation);
    let can_encrypt = key.algorithm == PublicKeyAlgorithm::Rsa
        && eku_allows
        && key_usage.is_none_or(|k| k.key_encipherment);
    let fingerprint = hex_upper(&Sha256::digest(&der));
    Ok(CertInfo {
        subject: tbs.subject.to_string(),
        issuer: tbs.issuer.to_string(),
        issuer_der: tbs.issuer.to_der().map_err(|_| CertError::Malformed)?,
        serial: tbs.serial_number.as_bytes().to_vec(),
        not_before,
        not_after,
        fingerprint,
        key,
        key_usage,
        extended_key_usage: extended_key_usage.map(|e| e.iter().map(oid_string).collect()),
        subject_key_id,
        addresses,
        can_sign,
        can_encrypt,
        der: der.to_vec(),
    })
}

fn unix(time: &x509_cert::time::Time) -> Result<i64, CertError> {
    i64::try_from(time.to_unix_duration().as_secs()).map_err(|_| CertError::Malformed)
}

fn usage(ku: &X509KeyUsage) -> KeyUsage {
    let has = |u: KeyUsages| ku.0.contains(u);
    KeyUsage {
        digital_signature: has(KeyUsages::DigitalSignature),
        non_repudiation: has(KeyUsages::NonRepudiation),
        key_encipherment: has(KeyUsages::KeyEncipherment),
        data_encipherment: has(KeyUsages::DataEncipherment),
        key_agreement: has(KeyUsages::KeyAgreement),
        key_cert_sign: has(KeyUsages::KeyCertSign),
        crl_sign: has(KeyUsages::CRLSign),
        encipher_only: has(KeyUsages::EncipherOnly),
        decipher_only: has(KeyUsages::DecipherOnly),
    }
}

fn public_key(
    algorithm: &AlgorithmIdentifierOwned,
    tbs: &x509_cert::TbsCertificate,
) -> Result<PublicKeyInfo, CertError> {
    let unsupported = |kind, bits| PublicKeyInfo {
        algorithm: PublicKeyAlgorithm::Unsupported(kind),
        bits,
        weak: false,
    };
    let key_bytes = tbs.subject_public_key_info.subject_public_key.raw_bytes();
    Ok(match algorithm.oid {
        RSA_ENCRYPTION => {
            let bits = rsa_bits(key_bytes)?;
            PublicKeyInfo {
                algorithm: PublicKeyAlgorithm::Rsa,
                bits,
                weak: bits < MIN_STRONG_RSA_BITS,
            }
        }
        RSASSA_PSS => unsupported(UnsupportedKeyType::RsaPss, rsa_bits(key_bytes)?),
        EC_PUBLIC_KEY => {
            let curve = algorithm
                .parameters
                .as_ref()
                .and_then(|p| p.decode_as::<ObjectIdentifier>().ok());
            match curve {
                Some(SECP256R1) => PublicKeyInfo {
                    algorithm: PublicKeyAlgorithm::EcdsaP256,
                    bits: 256,
                    weak: false,
                },
                Some(SECP384R1) => PublicKeyInfo {
                    algorithm: PublicKeyAlgorithm::EcdsaP384,
                    bits: 384,
                    weak: false,
                },
                _ => unsupported(UnsupportedKeyType::OtherCurve, 0),
            }
        }
        ED25519 => unsupported(UnsupportedKeyType::Ed25519, 256),
        ED448 => unsupported(UnsupportedKeyType::Ed448, 456),
        _ => unsupported(UnsupportedKeyType::Other, 0),
    })
}

/// The modulus size of a DER RSAPublicKey, in bits.
pub(crate) fn rsa_bits(key: &[u8]) -> Result<u32, CertError> {
    let key = RsaPublicKey::from_der(key).map_err(|_| CertError::Malformed)?;
    let modulus = key.modulus.as_bytes();
    let first = modulus.first().copied().unwrap_or(0);
    let bytes = u32::try_from(modulus.len()).map_err(|_| CertError::Malformed)?;
    Ok(bytes
        .saturating_mul(8)
        .saturating_sub(first.leading_zeros()))
}

/// The rfc822Name entries of a subjectAltName extension (RFC 5280 §4.2.1.6). Each GeneralName is
/// read on its own, so one bad entry drops only itself.
fn san_addresses(value: &[u8], out: &mut Vec<String>) -> Result<(), CertError> {
    let names = Vec::<Any>::from_der(value).map_err(|_| CertError::Malformed)?;
    let rfc822 = Tag::ContextSpecific {
        constructed: false,
        number: TagNumber::N1,
    };
    for name in names {
        if name.tag() == rfc822 {
            push_address(name.value(), out);
        }
    }
    Ok(())
}

/// The subject's PKCS #9 emailAddress attributes, when IA5String (RFC 5280 §4.1.2.6).
fn subject_addresses(subject: &x509_cert::name::Name, out: &mut Vec<String>) {
    for rdn in subject.0.iter() {
        for atv in rdn.0.iter() {
            if atv.oid == EMAIL_ADDRESS && atv.value.tag() == Tag::Ia5String {
                push_address(atv.value.value(), out);
            }
        }
    }
}

fn push_address(bytes: &[u8], out: &mut Vec<String>) {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    if !is_valid_address(text) {
        return;
    }
    // RFC 5280 §7.5: only the domain is compared without regard to case; the local part is
    // kept as written (#2146 self-review).
    let Some((local, domain)) = text.rsplit_once('@') else {
        return;
    };
    let address = format!("{local}@{}", domain.to_ascii_lowercase());
    if !out.contains(&address) {
        out.push(address);
    }
}

/// Whether `address` is a bare `local@domain` this release keeps: printable ASCII only (an
/// IA5String rfc822Name, RFC 5280 §4.2.1.6; RFC 8398 SmtpUTF8Mailbox is ignored), no space,
/// control character, display name or angle brackets, one `@` with a non-empty local part and a
/// domain of dot-separated non-empty labels.
pub fn is_valid_address(address: &str) -> bool {
    if address.is_empty() || address.len() > MAX_ADDRESS_BYTES {
        return false;
    }
    if !address
        .bytes()
        .all(|b| b.is_ascii_graphic() && !b"<>()[]\\,;:\"".contains(&b))
    {
        return false;
    }
    let mut parts = address.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !local.is_empty() && !domain.is_empty() && domain.split('.').all(|label| !label.is_empty())
}

/// The SMIMECapabilities attribute value of a signature (RFC 8551 §2.5.2), DER or BER: a
/// SEQUENCE OF SMIMECapability, in the sender's order of preference.
pub fn parse_smime_capabilities(input: &[u8]) -> Result<Vec<SmimeCapability>, CertError> {
    if input.len() > MAX_CERT_BYTES {
        return Err(CertError::TooLarge);
    }
    let der = ber::to_der(input, &ber::Limits::new(MAX_CERT_BYTES)).map_err(|e| match e {
        BerError::TooLarge => CertError::TooLarge,
        other => CertError::Encoding(other),
    })?;
    let caps = Vec::<AlgorithmIdentifierOwned>::from_der(&der).map_err(|_| CertError::Malformed)?;
    caps.into_iter()
        .map(|c| {
            Ok(SmimeCapability {
                oid: oid_string(&c.oid),
                parameters: c
                    .parameters
                    .map(|p| p.to_der())
                    .transpose()
                    .map_err(|_| CertError::Malformed)?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_with_display_parts_or_odd_bytes_are_dropped() {
        assert!(is_valid_address("a@example.org"));
        assert!(is_valid_address("A.B+tag@sub.example.org"));
        for bad in [
            "Alice <a@example.org>",
            "<a@example.org>",
            "a b@example.org",
            "a\0@example.org",
            "a\u{7}@example.org",
            "a\t@example.org",
            "\u{e9}@example.org",
            "a@b@example.org",
            "@example.org",
            "a@",
            "a@example..org",
            "a@.example.org",
            "\"a\"@example.org",
            "",
        ] {
            assert!(!is_valid_address(bad), "{bad:?} accepted");
        }
    }

    /// RFC 5280 §7.5: the local part is case-sensitive, so only the domain is lower-cased
    /// (#2146 self-review).
    #[test]
    fn domains_are_lower_cased_and_addresses_deduplicated() {
        let mut out = Vec::new();
        push_address(b"A@EXAMPLE.ORG", &mut out);
        push_address(b"A@example.org", &mut out);
        push_address(b"a@example.org", &mut out);
        push_address(b"Alice <b@example.org>", &mut out);
        push_address(&[0xff, b'@', b'x'], &mut out);
        assert_eq!(out, ["A@example.org", "a@example.org"]);
    }

    #[test]
    fn a_san_with_bad_entries_keeps_the_good_ones() {
        // SEQUENCE { [1] "Alice <a@example.org>", [1] "b@example.org", [2] "example.org",
        //            [1] "c\0@example.org" }
        let mut names = Vec::new();
        for (tag, value) in [
            (0x81u8, &b"Alice <a@example.org>"[..]),
            (0x81, b"b@example.org"),
            (0x82, b"example.org"),
            (0x81, b"c\0@example.org"),
        ] {
            names.push(tag);
            names.push(value.len() as u8);
            names.extend_from_slice(value);
        }
        let mut san = vec![0x30, names.len() as u8];
        san.extend_from_slice(&names);
        let mut out = Vec::new();
        assert_eq!(san_addresses(&san, &mut out), Ok(()));
        assert_eq!(out, ["b@example.org"]);
    }

    #[test]
    fn oversized_and_garbage_input_is_refused() {
        assert_eq!(
            parse_certificate(&vec![0x30; MAX_CERT_BYTES + 1]),
            Err(CertError::TooLarge)
        );
        assert_eq!(
            parse_certificate(b"-----BEGIN CERTIFICATE-----"),
            Err(CertError::Encoding(BerError::Truncated))
        );
        assert_eq!(parse_certificate(&[0x30, 0x00]), Err(CertError::Malformed));
    }
}
