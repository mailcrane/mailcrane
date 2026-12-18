//! Verifying CMS signed-data (RFC 5652 §5, RFC 8551 §3.5): a detached signature beside the
//! signed MIME entity (`multipart/signed`), or an opaque one with the content inside
//! (`application/pkcs7-mime; smime-type=signed-data`).
//!
//! This answers only "does the signature verify, and with which certificate the message carries".
//! Whether that certificate is trusted, names the sender, or may sign mail is the caller's
//! question: the chain goes to the platform's [`crate::ChainValidator`] (#667, core).
//!
//! What is checked, per SignerInfo (at most [`MAX_CHECKED_SIGNERS`] of them):
//! - the digest is SHA-1, SHA-256, SHA-384 or SHA-512 (anything else, MD5 included, is
//!   [`SignerCheck::Unreadable`]); SHA-1 that verifies is [`SignerCheck::WeakHash`];
//! - with signedAttrs: `messageDigest` equals the content's digest, `contentType` equals the
//!   eContentType (both required, RFC 5652 §5.3), an ESS signing-certificate attribute, when
//!   present, names the signer's certificate, and the signature is over the signedAttrs as the
//!   message encodes them (re-tagged SET OF, §5.4), never over a re-encoding;
//! - without signedAttrs: the eContentType is id-data and the signature is over the content's
//!   digest;
//! - the signature: RSASSA-PKCS1-v1_5, RSASSA-PSS (SHA-2 only) or ECDSA on P-256 or P-384.

use cms::content_info::ContentInfo;
use cms::signed_data::{EncapsulatedContentInfo, SignerIdentifier, SignerInfo};
use der::asn1::ObjectIdentifier;
use der::{Any, Decode, Encode, Tag, Tagged};
use rsa::pkcs1::{DecodeRsaPublicKey, RsaPssParams};
use rsa::{Pkcs1v15Sign, Pss, RsaPublicKey};
use sha1::Sha1;
use sha2::{Sha256, Sha384, Sha512};
use spki::AlgorithmIdentifierOwned;
use thiserror::Error;
use x509_cert::Certificate;
use zeroize::Zeroizing;

use crate::ber::{self, BerError};
use crate::cert::{parse_certificate, CertInfo, PublicKeyAlgorithm};
use crate::cms::{
    certificate_bytes, identifier_from_issuer_serial, members, signer_info, CmsError,
    CmsIdentifier, CONTEXT_0, CONTEXT_1, ID_DATA, ID_SIGNED_DATA, SMIME_CAPABILITIES,
};
use crate::digest::Hash;
use crate::ess;
use crate::{MAX_CMS_BYTES, MAX_SIGNERS};

/// How many SignerInfos are checked; the rest are ignored (#667: a message with 100 signers
/// costs four verifications, not a hundred).
pub const MAX_CHECKED_SIGNERS: usize = 4;

/// pkcs-9 messageDigest (RFC 5652 §11.2).
const MESSAGE_DIGEST: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.4");
/// pkcs-9 contentType (RFC 5652 §11.1).
const CONTENT_TYPE: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.3");

const RSA_ENCRYPTION: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1");
const SHA1_WITH_RSA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.5");
const RSASSA_PSS: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.10");
const SHA256_WITH_RSA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.11");
const SHA384_WITH_RSA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.12");
const SHA512_WITH_RSA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.13");
const ID_MGF1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.8");
const EC_PUBLIC_KEY: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
const ECDSA_WITH_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");
const ECDSA_WITH_SHA384: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.3");
const ECDSA_WITH_SHA512: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.4");

/// One signer's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignerCheck {
    /// The signature verifies with a SHA-2 digest.
    Valid,
    /// The signature verifies, but over SHA-1.
    WeakHash,
    /// The signature, a signed attribute or the ESS certificate hash doesn't match.
    Bad,
    /// An algorithm this crate doesn't verify (MD5, an unknown OID, a key type it can't use),
    /// or a SignerInfo that can't be read at all.
    Unreadable,
    /// The message doesn't carry the certificate the signer names.
    UnknownSigner,
}

/// One SignerInfo, checked.
#[derive(Debug, Clone)]
pub struct SignerResult {
    /// The verdict.
    pub check: SignerCheck,
    /// The signer's certificate, when the message carries it.
    pub certificate: Option<CertInfo>,
    /// The signed SMIMECapabilities attribute's value, DER (RFC 8551 §2.5.2), when present.
    pub capabilities: Option<Vec<u8>>,
}

/// A signed-data, verified.
#[derive(Debug, Clone)]
pub struct SignedVerification {
    /// The first [`MAX_CHECKED_SIGNERS`] signers, in the message's order.
    pub signers: Vec<SignerResult>,
    /// Every certificate the message carries, DER as sent: for the chain only.
    pub certificates: Vec<Vec<u8>>,
    /// The encapsulated content of an opaque signed-data; `None` for a detached one.
    pub content: Option<Zeroizing<Vec<u8>>>,
}

/// Why a signed-data couldn't be verified at all. Never carries input bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum VerifyError {
    /// A size, depth or count limit.
    #[error("signed-data over a limit")]
    OverLimit,
    /// Not a readable ContentInfo or SignedData.
    #[error("signed-data malformed")]
    Malformed,
    /// A ContentInfo of another type.
    #[error("not signed-data")]
    NotSigned,
}

impl From<CmsError> for VerifyError {
    fn from(e: CmsError) -> Self {
        match e {
            CmsError::TooLarge
            | CmsError::TooManyCertificates
            | CmsError::TooManySigners
            | CmsError::TooManyRecipients
            | CmsError::TooManyAttributes => Self::OverLimit,
            CmsError::Encoding(b) => from_ber(b),
            CmsError::Malformed => Self::Malformed,
        }
    }
}

fn from_ber(e: BerError) -> VerifyError {
    match e {
        BerError::TooLarge | BerError::TooDeep | BerError::TooManyElements => {
            VerifyError::OverLimit
        }
        _ => VerifyError::Malformed,
    }
}

/// Verifies a detached signature (`application/pkcs7-signature`) over `content`, the signed
/// MIME entity exactly as sent, canonicalised to CRLF by the caller (RFC 8551 §3.1.1).
pub fn verify_detached(cms: &[u8], content: &[u8]) -> Result<SignedVerification, VerifyError> {
    verify(cms, Some(content))
}

/// Verifies an opaque signed-data and returns its content.
pub fn verify_opaque(cms: &[u8]) -> Result<SignedVerification, VerifyError> {
    verify(cms, None)
}

fn verify(cms: &[u8], detached: Option<&[u8]>) -> Result<SignedVerification, VerifyError> {
    if cms.len() > MAX_CMS_BYTES {
        return Err(VerifyError::OverLimit);
    }
    let der = ber::to_der(cms, &ber::Limits::new(MAX_CMS_BYTES)).map_err(from_ber)?;
    let info = ContentInfo::from_der(&der).map_err(|_| VerifyError::Malformed)?;
    if info.content_type != ID_SIGNED_DATA {
        return Err(VerifyError::NotSigned);
    }
    let body = info.content.to_der().map_err(|_| VerifyError::Malformed)?;
    let fields = Vec::<Any>::from_der(&body).map_err(|_| VerifyError::Malformed)?;
    let mut fields = fields.iter();
    let version = fields.next().ok_or(VerifyError::Malformed)?;
    let digests = fields.next().ok_or(VerifyError::Malformed)?;
    if version.tag() != Tag::Integer || digests.tag() != Tag::Set {
        return Err(VerifyError::Malformed);
    }
    let encap = fields
        .next()
        .ok_or(VerifyError::Malformed)?
        .decode_as::<EncapsulatedContentInfo>()
        .map_err(|_| VerifyError::Malformed)?;
    let mut next = fields.next().ok_or(VerifyError::Malformed)?;
    let mut certificates = Vec::new();
    if next.tag() == CONTEXT_0 {
        certificates = certificate_bytes(next)?;
        next = fields.next().ok_or(VerifyError::Malformed)?;
    }
    if next.tag() == CONTEXT_1 {
        next = fields.next().ok_or(VerifyError::Malformed)?;
    }
    if next.tag() != Tag::Set || fields.next().is_some() {
        return Err(VerifyError::Malformed);
    }
    let infos = members(next)?;
    if infos.len() > MAX_SIGNERS {
        return Err(VerifyError::OverLimit);
    }
    if infos.is_empty() {
        return Err(VerifyError::Malformed);
    }

    // The content: the detached entity, or the eContent OCTET STRING's octets (a streamed
    // constructed one was flattened by the normaliser).
    let embedded = match &encap.econtent {
        Some(e) if e.tag() == Tag::OctetString => Some(Zeroizing::new(e.value().to_vec())),
        Some(_) => return Err(VerifyError::Malformed),
        None => None,
    };
    let content: &[u8] = match (detached, &embedded) {
        (Some(d), _) => d,
        (None, Some(e)) => e,
        (None, None) => return Err(VerifyError::Malformed),
    };

    let parsed: Vec<CertInfo> = certificates
        .iter()
        .filter_map(|c| parse_certificate(c).ok())
        .collect();
    let mut signers = Vec::new();
    for raw in infos.iter().take(MAX_CHECKED_SIGNERS) {
        // A SignerInfo that can't be read is that signer's verdict only: it never hides what
        // the others say (a junk one put first must not turn a Bad signature into Unreadable).
        signers.push(
            check_signer(raw, &encap.econtent_type, content, &parsed).unwrap_or(SignerResult {
                check: SignerCheck::Unreadable,
                certificate: None,
                capabilities: None,
            }),
        );
    }
    Ok(SignedVerification {
        signers,
        certificates,
        content: if detached.is_none() { embedded } else { None },
    })
}

fn check_signer(
    raw: &Any,
    content_type: &ObjectIdentifier,
    content: &[u8],
    certificates: &[CertInfo],
) -> Result<SignerResult, VerifyError> {
    let info = signer_info(raw)?;
    // The signedAttrs exactly as the message encodes them: `cms` would sort the SET again.
    let signed_attrs = members(raw)?
        .into_iter()
        .find(|f| f.tag() == CONTEXT_0)
        .map(|f| f.to_der())
        .transpose()
        .map_err(|_| VerifyError::Malformed)?;
    let capabilities = info
        .signed_attrs
        .iter()
        .flat_map(|attrs| attrs.iter())
        .find(|a| a.oid == SMIME_CAPABILITIES)
        .and_then(|a| a.values.iter().next())
        .and_then(|v| v.to_der().ok());
    let certificate = find_certificate(&info, certificates)?;
    let check = match &certificate {
        None => SignerCheck::UnknownSigner,
        Some(cert) => judge(&info, signed_attrs, content_type, content, cert),
    };
    Ok(SignerResult {
        check,
        certificate,
        capabilities,
    })
}

fn find_certificate(
    info: &SignerInfo,
    certificates: &[CertInfo],
) -> Result<Option<CertInfo>, VerifyError> {
    let id = match &info.sid {
        SignerIdentifier::IssuerAndSerialNumber(i) => {
            identifier_from_issuer_serial(&i.issuer, &i.serial_number)?
        }
        SignerIdentifier::SubjectKeyIdentifier(ski) => {
            CmsIdentifier::SubjectKeyId(ski.0.as_bytes().to_vec())
        }
    };
    Ok(certificates.iter().find(|c| identifies(&id, c)).cloned())
}

/// Whether a CMS signer or recipient identifier names `cert`.
pub(crate) fn identifies(id: &CmsIdentifier, cert: &CertInfo) -> bool {
    match id {
        CmsIdentifier::IssuerAndSerial { issuer, serial } => {
            *issuer == cert.issuer_der && *serial == cert.serial
        }
        CmsIdentifier::SubjectKeyId(ski) => cert.subject_key_id.as_ref() == Some(ski),
    }
}

fn judge(
    info: &SignerInfo,
    signed_attrs: Option<Vec<u8>>,
    content_type: &ObjectIdentifier,
    content: &[u8],
    cert: &CertInfo,
) -> SignerCheck {
    let Some(hash) = Hash::from_oid(&info.digest_alg.oid) else {
        return SignerCheck::Unreadable;
    };
    let content_digest = hash.digest(content);
    let to_verify = match (&info.signed_attrs, signed_attrs) {
        (Some(attrs), Some(mut encoded)) => {
            let attribute = |oid: ObjectIdentifier| {
                let mut found = attrs.iter().filter(|a| a.oid == oid);
                // Exactly one attribute with exactly one value (RFC 5652 §5.3).
                match (found.next(), found.next()) {
                    (Some(a), None) if a.values.len() == 1 => a.values.iter().next().cloned(),
                    _ => None,
                }
            };
            let digest_ok = attribute(MESSAGE_DIGEST).is_some_and(|v| {
                v.tag() == Tag::OctetString && v.value() == content_digest.as_slice()
            });
            let type_ok = attribute(CONTENT_TYPE)
                .is_some_and(|v| v.decode_as::<ObjectIdentifier>().ok() == Some(*content_type));
            if !digest_ok || !type_ok {
                return SignerCheck::Bad;
            }
            for (oid, v2) in [
                (ess::SIGNING_CERTIFICATE_V2, true),
                (ess::SIGNING_CERTIFICATE, false),
            ] {
                if attrs.iter().any(|a| a.oid == oid) {
                    let named =
                        attribute(oid).is_some_and(|v| ess::names_certificate(&v, v2, &cert.der));
                    if !named {
                        return SignerCheck::Bad;
                    }
                }
            }
            // RFC 5652 §5.4: the signature covers the EXPLICIT SET OF encoding.
            match encoded.first_mut() {
                Some(tag) => *tag = 0x31,
                None => return SignerCheck::Bad,
            }
            hash.digest(&encoded)
        }
        (None, None) => {
            if *content_type != ID_DATA {
                return SignerCheck::Bad;
            }
            content_digest
        }
        _ => return SignerCheck::Bad,
    };
    match verify_signature(
        cert,
        &info.signature_algorithm,
        hash,
        &to_verify,
        info.signature.as_bytes(),
    ) {
        Outcome::Verified if hash == Hash::Sha1 => SignerCheck::WeakHash,
        Outcome::Verified => SignerCheck::Valid,
        Outcome::Failed => SignerCheck::Bad,
        Outcome::Unreadable => SignerCheck::Unreadable,
    }
}

enum Outcome {
    Verified,
    Failed,
    Unreadable,
}

fn verify_signature(
    cert: &CertInfo,
    algorithm: &AlgorithmIdentifierOwned,
    hash: Hash,
    digest: &[u8],
    signature: &[u8],
) -> Outcome {
    let Ok(parsed) = Certificate::from_der(&cert.der) else {
        return Outcome::Unreadable;
    };
    let key = parsed
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .raw_bytes();
    let named = |expected: Hash| {
        if hash == expected {
            None
        } else {
            Some(Outcome::Unreadable)
        }
    };
    match (cert.key.algorithm, algorithm.oid) {
        (
            PublicKeyAlgorithm::Rsa,
            oid @ (RSA_ENCRYPTION | SHA1_WITH_RSA | SHA256_WITH_RSA | SHA384_WITH_RSA
            | SHA512_WITH_RSA),
        ) => {
            let mismatch = match oid {
                SHA1_WITH_RSA => named(Hash::Sha1),
                SHA256_WITH_RSA => named(Hash::Sha256),
                SHA384_WITH_RSA => named(Hash::Sha384),
                SHA512_WITH_RSA => named(Hash::Sha512),
                _ => None,
            };
            if let Some(m) = mismatch {
                return m;
            }
            let Ok(key) = RsaPublicKey::from_pkcs1_der(key) else {
                return Outcome::Unreadable;
            };
            let scheme = match hash {
                Hash::Sha1 => Pkcs1v15Sign::new::<Sha1>(),
                Hash::Sha256 => Pkcs1v15Sign::new::<Sha256>(),
                Hash::Sha384 => Pkcs1v15Sign::new::<Sha384>(),
                Hash::Sha512 => Pkcs1v15Sign::new::<Sha512>(),
            };
            outcome(key.verify(scheme, digest, signature).is_ok())
        }
        (PublicKeyAlgorithm::Rsa, RSASSA_PSS) => {
            let Some(salt) = pss_salt(algorithm, hash) else {
                return Outcome::Unreadable;
            };
            let Ok(key) = RsaPublicKey::from_pkcs1_der(key) else {
                return Outcome::Unreadable;
            };
            let scheme = match hash {
                Hash::Sha256 => Pss::new_with_salt::<Sha256>(salt),
                Hash::Sha384 => Pss::new_with_salt::<Sha384>(salt),
                Hash::Sha512 => Pss::new_with_salt::<Sha512>(salt),
                Hash::Sha1 => return Outcome::Unreadable,
            };
            outcome(key.verify(scheme, digest, signature).is_ok())
        }
        (
            curve @ (PublicKeyAlgorithm::EcdsaP256 | PublicKeyAlgorithm::EcdsaP384),
            oid @ (EC_PUBLIC_KEY | ECDSA_WITH_SHA256 | ECDSA_WITH_SHA384 | ECDSA_WITH_SHA512),
        ) => {
            let mismatch = match oid {
                ECDSA_WITH_SHA256 => named(Hash::Sha256),
                ECDSA_WITH_SHA384 => named(Hash::Sha384),
                ECDSA_WITH_SHA512 => named(Hash::Sha512),
                _ => None,
            };
            if let Some(m) = mismatch {
                return m;
            }
            use p256::ecdsa::signature::hazmat::PrehashVerifier;
            let ok = if curve == PublicKeyAlgorithm::EcdsaP256 {
                let Ok(key) = p256::ecdsa::VerifyingKey::from_sec1_bytes(key) else {
                    return Outcome::Unreadable;
                };
                p256::ecdsa::Signature::from_der(signature)
                    .is_ok_and(|s| key.verify_prehash(digest, &s).is_ok())
            } else {
                let Ok(key) = p384::ecdsa::VerifyingKey::from_sec1_bytes(key) else {
                    return Outcome::Unreadable;
                };
                p384::ecdsa::Signature::from_der(signature)
                    .is_ok_and(|s| key.verify_prehash(digest, &s).is_ok())
            };
            outcome(ok)
        }
        _ => Outcome::Unreadable,
    }
}

fn outcome(verified: bool) -> Outcome {
    if verified {
        Outcome::Verified
    } else {
        Outcome::Failed
    }
}

/// The salt length of RSASSA-PSS parameters (RFC 4055 §3.1) whose hash and MGF1 hash are both
/// the SignerInfo's digest, a SHA-2 one; `None` for anything else.
fn pss_salt(algorithm: &AlgorithmIdentifierOwned, hash: Hash) -> Option<usize> {
    let params = algorithm.parameters.as_ref()?.to_der().ok()?;
    let params = RsaPssParams::from_der(&params).ok()?;
    let named = Hash::from_oid(&params.hash.oid)?;
    let mgf_hash = params.mask_gen.parameters.as_ref()?.oid;
    if params.mask_gen.oid != ID_MGF1
        || Hash::from_oid(&mgf_hash) != Some(named)
        || named != hash
        || named == Hash::Sha1
    {
        return None;
    }
    Some(usize::from(params.salt_len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_is_refused_without_panicking() {
        assert_eq!(verify_opaque(&[]).err(), Some(VerifyError::Malformed));
        assert_eq!(
            verify_opaque(&[0x30, 0x00]).err(),
            Some(VerifyError::Malformed)
        );
        assert_eq!(
            verify_detached(&vec![0; MAX_CMS_BYTES + 1], b"").err(),
            Some(VerifyError::OverLimit)
        );
        // ContentInfo { id-data, [0] NULL }: not signed-data.
        let data = [
            0x30, 0x0f, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x01, 0xa0,
            0x02, 0x05, 0x00,
        ];
        assert_eq!(verify_opaque(&data).err(), Some(VerifyError::NotSigned));
    }
}
