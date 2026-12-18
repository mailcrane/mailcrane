//! The structure of a CMS message (RFC 5652), parse only.
//!
//! [`parse_content_info`] says what kind of CMS content a message holds and exposes what #667
//! needs to pick keys and certificates: signer and recipient identifiers, algorithm OIDs, and the
//! certificates a signed message carries. It never verifies a signature or decrypts anything:
//! `cms_signed` and `cms_enveloped` do (#667), with the field readers shared from here.

use cms::content_info::ContentInfo;
use cms::enveloped_data::{KeyAgreeRecipientIdentifier, RecipientIdentifier, RecipientInfo};
use cms::signed_data::{EncapsulatedContentInfo, SignerIdentifier, SignerInfo};
use der::asn1::ObjectIdentifier;
use der::{Any, Decode, Encode, Reader, SliceReader, Tag, TagNumber, Tagged};
use spki::AlgorithmIdentifierOwned;
use thiserror::Error;

use crate::ber::{self, BerError};
use crate::cert::{parse_smime_capabilities, SmimeCapability};
use crate::{
    oid_string, MAX_ATTRIBUTES, MAX_CERTS_PER_MESSAGE, MAX_CMS_BYTES, MAX_RECIPIENTS, MAX_SIGNERS,
};

pub(crate) const ID_DATA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.1");
pub(crate) const ID_SIGNED_DATA: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.2");
pub(crate) const ID_ENVELOPED_DATA: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.3");
/// id-ct-authEnvelopedData (RFC 5083 §1).
pub(crate) const ID_AUTH_ENVELOPED_DATA: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.1.23");
/// id-ct-compressedData (RFC 3274 §1.1).
pub(crate) const ID_COMPRESSED_DATA: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.1.9");
/// smimeCapabilities (RFC 8551 §2.5.2).
pub(crate) const SMIME_CAPABILITIES: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.15");

/// Why a CMS message was refused. Never carries input bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum CmsError {
    /// Over [`MAX_CMS_BYTES`].
    #[error("CMS message over the size limit")]
    TooLarge,
    /// The BER normaliser refused it (depth, element count, bad encoding).
    #[error("CMS encoding refused: {0}")]
    Encoding(BerError),
    /// More than [`MAX_CERTS_PER_MESSAGE`] certificates.
    #[error("too many certificates")]
    TooManyCertificates,
    /// More than [`MAX_SIGNERS`] signers.
    #[error("too many signers")]
    TooManySigners,
    /// More than [`MAX_RECIPIENTS`] recipients.
    #[error("too many recipients")]
    TooManyRecipients,
    /// A signer with more than [`MAX_ATTRIBUTES`] attributes, or an attribute with more values.
    #[error("too many attributes")]
    TooManyAttributes,
    /// Not a CMS ContentInfo, or one whose fields don't decode.
    #[error("not a valid CMS message")]
    Malformed,
}

/// A signer or recipient as CMS names it (RFC 5652 §5.3, §6.2.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CmsIdentifier {
    /// issuerAndSerialNumber: the issuer Name (DER) and the serial's content octets.
    IssuerAndSerial {
        /// The issuer, DER.
        issuer: Vec<u8>,
        /// The serial number's content octets.
        serial: Vec<u8>,
    },
    /// subjectKeyIdentifier.
    SubjectKeyId(Vec<u8>),
}

/// One SignerInfo (RFC 5652 §5.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignerSummary {
    /// Who signed.
    pub id: CmsIdentifier,
    /// digestAlgorithm, dotted.
    pub digest_algorithm: String,
    /// signatureAlgorithm, dotted.
    pub signature_algorithm: String,
    /// Whether signed attributes are present.
    pub has_signed_attributes: bool,
    /// The SMIMECapabilities signed attribute, when present and readable.
    pub smime_capabilities: Option<Vec<SmimeCapability>>,
}

/// signed-data (RFC 5652 §5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedSummary {
    /// digestAlgorithms, dotted.
    pub digest_algorithms: Vec<String>,
    /// eContentType, dotted.
    pub content_type: String,
    /// No eContent: a detached signature (multipart/signed).
    pub detached: bool,
    /// The X.509 certificates it carries, DER, at most [`MAX_CERTS_PER_MESSAGE`].
    pub certificates: Vec<Vec<u8>>,
    /// The signers, at most [`MAX_SIGNERS`].
    pub signers: Vec<SignerSummary>,
}

/// What kind of RecipientInfo (RFC 5652 §6.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecipientKind {
    /// ktri: key transport (RSA).
    KeyTransport,
    /// kari: key agreement (ECDH).
    KeyAgreement,
    /// kekri: a previously shared key.
    Kek,
    /// pwri: a password.
    Password,
    /// ori: anything else.
    Other,
}

/// One RecipientInfo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipientSummary {
    /// Its kind.
    pub kind: RecipientKind,
    /// The certificates it names: one for key transport, one per recipient for key agreement,
    /// none for the other kinds.
    pub ids: Vec<CmsIdentifier>,
    /// keyEncryptionAlgorithm, dotted, when the kind has one.
    pub key_encryption_algorithm: Option<String>,
    /// The wrapped content key, for key transport only: what
    /// [`crate::SmimeKeyOps::decrypt_key_transport`] unwraps.
    pub encrypted_key: Option<Vec<u8>>,
}

/// enveloped-data (RFC 5652 §6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvelopedSummary {
    /// The recipients.
    pub recipients: Vec<RecipientSummary>,
    /// contentEncryptionAlgorithm, dotted.
    pub content_encryption_algorithm: String,
}

/// What a CMS ContentInfo holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CmsContent {
    /// signed-data.
    Signed(SignedSummary),
    /// enveloped-data.
    Enveloped(EnvelopedSummary),
    /// authEnveloped-data (RFC 5083); classified by OID only ([`crate::decrypt`] reads it).
    AuthEnveloped,
    /// compressed-data (RFC 3274).
    Compressed,
    /// Plain data.
    Data,
    /// Any other content type, dotted.
    Other(String),
}

/// Classifies a CMS ContentInfo, DER or BER. See [`CmsContent`].
pub fn parse_content_info(input: &[u8]) -> Result<CmsContent, CmsError> {
    if input.len() > MAX_CMS_BYTES {
        return Err(CmsError::TooLarge);
    }
    let der = ber::to_der(input, &ber::Limits::new(MAX_CMS_BYTES)).map_err(|e| match e {
        BerError::TooLarge => CmsError::TooLarge,
        other => CmsError::Encoding(other),
    })?;
    let info = ContentInfo::from_der(&der).map_err(|_| CmsError::Malformed)?;
    let content = info.content.to_der().map_err(|_| CmsError::Malformed)?;
    Ok(match info.content_type {
        ID_SIGNED_DATA => CmsContent::Signed(signed(&content)?),
        ID_ENVELOPED_DATA => CmsContent::Enveloped(enveloped(&content)?),
        ID_AUTH_ENVELOPED_DATA => CmsContent::AuthEnveloped,
        ID_COMPRESSED_DATA => CmsContent::Compressed,
        ID_DATA => CmsContent::Data,
        other => CmsContent::Other(oid_string(&other)),
    })
}

/// Whether `input` is a ContentInfo whose contentType is signed-data (RFC 5652 §5). Only the
/// type is read: the signed-data itself isn't parsed or held to [`parse_content_info`]'s limits.
pub fn is_signed_data(input: &[u8]) -> bool {
    if input.len() > MAX_CMS_BYTES {
        return false;
    }
    ber::to_der(input, &ber::Limits::new(MAX_CMS_BYTES))
        .ok()
        .and_then(|der| ContentInfo::from_der(&der).ok())
        .is_some_and(|info| info.content_type == ID_SIGNED_DATA)
}

pub(crate) fn identifier_from_issuer_serial(
    issuer: &x509_cert::name::Name,
    serial: &x509_cert::serial_number::SerialNumber,
) -> Result<CmsIdentifier, CmsError> {
    Ok(CmsIdentifier::IssuerAndSerial {
        issuer: issuer.to_der().map_err(|_| CmsError::Malformed)?,
        serial: serial.as_bytes().to_vec(),
    })
}

pub(crate) const CONTEXT_0: Tag = Tag::ContextSpecific {
    constructed: true,
    number: TagNumber::N0,
};
pub(crate) const CONTEXT_1: Tag = Tag::ContextSpecific {
    constructed: true,
    number: TagNumber::N1,
};

/// The members of a constructed element, as they come: not sorted, duplicates kept.
pub(crate) fn members(element: &Any) -> Result<Vec<Any>, CmsError> {
    let mut reader = SliceReader::new(element.value()).map_err(|_| CmsError::Malformed)?;
    let mut out = Vec::new();
    while !reader.is_finished() {
        out.push(Any::decode(&mut reader).map_err(|_| CmsError::Malformed)?);
    }
    Ok(out)
}

/// Reads SignedData (RFC 5652 §5.1) field by field rather than with `cms`'s type. That type
/// decodes each SET OF as a sorted set: it refuses an exact duplicate (a certificate sent twice,
/// which some clients do), and it compares certificates by re-encoding them, in time that grows
/// with the square of their count, before any cap here could run (#2146 self-review).
fn signed(content: &[u8]) -> Result<SignedSummary, CmsError> {
    let fields = Vec::<Any>::from_der(content).map_err(|_| CmsError::Malformed)?;
    let mut fields = fields.iter();
    let version = fields.next().ok_or(CmsError::Malformed)?;
    let digests = fields.next().ok_or(CmsError::Malformed)?;
    if version.tag() != Tag::Integer || digests.tag() != Tag::Set {
        return Err(CmsError::Malformed);
    }
    let mut digest_algorithms = Vec::new();
    for algorithm in members(digests)? {
        let algorithm = algorithm
            .decode_as::<AlgorithmIdentifierOwned>()
            .map_err(|_| CmsError::Malformed)?;
        digest_algorithms.push(oid_string(&algorithm.oid));
    }
    let encap = fields.next().ok_or(CmsError::Malformed)?;
    let encap = encap
        .decode_as::<EncapsulatedContentInfo>()
        .map_err(|_| CmsError::Malformed)?;
    let mut next = fields.next().ok_or(CmsError::Malformed)?;
    let mut certificates = Vec::new();
    if next.tag() == CONTEXT_0 {
        certificates = certificate_bytes(next)?;
        next = fields.next().ok_or(CmsError::Malformed)?;
    }
    if next.tag() == CONTEXT_1 {
        // crls: not read.
        next = fields.next().ok_or(CmsError::Malformed)?;
    }
    if next.tag() != Tag::Set || fields.next().is_some() {
        return Err(CmsError::Malformed);
    }
    let infos = members(next)?;
    if infos.len() > MAX_SIGNERS {
        return Err(CmsError::TooManySigners);
    }
    let mut signers = Vec::new();
    for raw in &infos {
        let info = signer_info(raw)?;
        let id = match &info.sid {
            SignerIdentifier::IssuerAndSerialNumber(i) => {
                identifier_from_issuer_serial(&i.issuer, &i.serial_number)?
            }
            SignerIdentifier::SubjectKeyIdentifier(ski) => {
                CmsIdentifier::SubjectKeyId(ski.0.as_bytes().to_vec())
            }
        };
        let smime_capabilities = info
            .signed_attrs
            .iter()
            .flat_map(|attrs| attrs.iter())
            .find(|a| a.oid == SMIME_CAPABILITIES)
            .and_then(|a| a.values.iter().next())
            .and_then(|v| v.to_der().ok())
            .and_then(|v| parse_smime_capabilities(&v).ok());
        signers.push(SignerSummary {
            id,
            digest_algorithm: oid_string(&info.digest_alg.oid),
            signature_algorithm: oid_string(&info.signature_algorithm.oid),
            has_signed_attributes: info.signed_attrs.is_some(),
            smime_capabilities,
        });
    }
    Ok(SignedSummary {
        digest_algorithms,
        content_type: oid_string(&encap.econtent_type),
        detached: encap.econtent.is_none(),
        certificates,
        signers,
    })
}

/// Decodes one SignerInfo, after checking on the raw element that its attribute sets
/// (signedAttrs `[0]`, unsignedAttrs `[1]`) and each attribute's values, which `cms` sorts,
/// stay within [`MAX_ATTRIBUTES`].
pub(crate) fn signer_info(raw: &Any) -> Result<SignerInfo, CmsError> {
    for field in members(raw)? {
        if field.tag() != CONTEXT_0 && field.tag() != CONTEXT_1 {
            continue;
        }
        let attributes = members(&field)?;
        if attributes.len() > MAX_ATTRIBUTES {
            return Err(CmsError::TooManyAttributes);
        }
        for attribute in &attributes {
            let parts = members(attribute)?;
            let values = parts.get(1).ok_or(CmsError::Malformed)?;
            if members(values)?.len() > MAX_ATTRIBUTES {
                return Err(CmsError::TooManyAttributes);
            }
        }
    }
    raw.decode_as::<SignerInfo>()
        .map_err(|_| CmsError::Malformed)
}

/// The certificates of a SignedData (RFC 5652 §5.1, `certificates [0] IMPLICIT
/// CertificateSet`) as the bytes the message carries, not as `x509-cert` would re-encode them:
/// a certificate's signature covers its exact encoding. Only the `certificate` choice (a plain
/// SEQUENCE) is kept; the other choices are context-tagged (RFC 5652 §10.2.2).
pub(crate) fn certificate_bytes(set: &Any) -> Result<Vec<Vec<u8>>, CmsError> {
    let mut reader = SliceReader::new(set.value()).map_err(|_| CmsError::Malformed)?;
    let mut certificates = Vec::new();
    while !reader.is_finished() {
        let choice = Any::decode(&mut reader).map_err(|_| CmsError::Malformed)?;
        if choice.tag() != Tag::Sequence {
            continue;
        }
        if certificates.len() == MAX_CERTS_PER_MESSAGE {
            return Err(CmsError::TooManyCertificates);
        }
        certificates.push(choice.to_der().map_err(|_| CmsError::Malformed)?);
    }
    Ok(certificates)
}

/// Reads EnvelopedData (RFC 5652 §6.1) field by field rather than with `cms`'s strict type, so
/// an encryptedContent sent as a constructed `[0]` (OpenSSL `-stream`, which a schema-less BER
/// normaliser can't flatten) still classifies.
fn enveloped(content: &[u8]) -> Result<EnvelopedSummary, CmsError> {
    let fields = Vec::<Any>::from_der(content).map_err(|_| CmsError::Malformed)?;
    let mut fields = fields.into_iter();
    let version = fields.next().ok_or(CmsError::Malformed)?;
    if version.tag() != Tag::Integer {
        return Err(CmsError::Malformed);
    }
    let mut next = fields.next().ok_or(CmsError::Malformed)?;
    if next.tag() == CONTEXT_0 {
        // originatorInfo: not read.
        next = fields.next().ok_or(CmsError::Malformed)?;
    }
    // recipientInfos is a SET OF: each member is decoded on its own, so `cms` never sorts it
    // (see `signed`), after the count is checked.
    if next.tag() != Tag::Set {
        return Err(CmsError::Malformed);
    }
    let infos = members(&next)?;
    if infos.len() > MAX_RECIPIENTS {
        return Err(CmsError::TooManyRecipients);
    }
    let encrypted = fields.next().ok_or(CmsError::Malformed)?;
    let encrypted = Vec::<Any>::from_der(&encrypted.to_der().map_err(|_| CmsError::Malformed)?)
        .map_err(|_| CmsError::Malformed)?;
    let algorithm = encrypted.get(1).ok_or(CmsError::Malformed)?;
    let algorithm = algorithm
        .decode_as::<AlgorithmIdentifierOwned>()
        .map_err(|_| CmsError::Malformed)?;
    let mut recipients = Vec::new();
    for info in &infos {
        // A CHOICE: decoded from the whole element, tag included.
        let info = RecipientInfo::from_der(&info.to_der().map_err(|_| CmsError::Malformed)?)
            .map_err(|_| CmsError::Malformed)?;
        recipients.push(recipient(&info)?);
    }
    Ok(EnvelopedSummary {
        recipients,
        content_encryption_algorithm: oid_string(&algorithm.oid),
    })
}

fn recipient(info: &RecipientInfo) -> Result<RecipientSummary, CmsError> {
    Ok(match info {
        RecipientInfo::Ktri(k) => RecipientSummary {
            kind: RecipientKind::KeyTransport,
            ids: vec![match &k.rid {
                RecipientIdentifier::IssuerAndSerialNumber(i) => {
                    identifier_from_issuer_serial(&i.issuer, &i.serial_number)?
                }
                RecipientIdentifier::SubjectKeyIdentifier(ski) => {
                    CmsIdentifier::SubjectKeyId(ski.0.as_bytes().to_vec())
                }
            }],
            key_encryption_algorithm: Some(oid_string(&k.key_enc_alg.oid)),
            encrypted_key: Some(k.enc_key.as_bytes().to_vec()),
        },
        RecipientInfo::Kari(k) => {
            let mut ids = Vec::new();
            for key in k.recipient_enc_keys.iter() {
                ids.push(match &key.rid {
                    KeyAgreeRecipientIdentifier::IssuerAndSerialNumber(i) => {
                        identifier_from_issuer_serial(&i.issuer, &i.serial_number)?
                    }
                    KeyAgreeRecipientIdentifier::RKeyId(r) => {
                        CmsIdentifier::SubjectKeyId(r.subject_key_identifier.0.as_bytes().to_vec())
                    }
                });
            }
            RecipientSummary {
                kind: RecipientKind::KeyAgreement,
                ids,
                key_encryption_algorithm: Some(oid_string(&k.key_enc_alg.oid)),
                encrypted_key: None,
            }
        }
        RecipientInfo::Kekri(k) => RecipientSummary {
            kind: RecipientKind::Kek,
            ids: Vec::new(),
            key_encryption_algorithm: Some(oid_string(&k.key_enc_alg.oid)),
            encrypted_key: None,
        },
        RecipientInfo::Pwri(p) => RecipientSummary {
            kind: RecipientKind::Password,
            ids: Vec::new(),
            key_encryption_algorithm: Some(oid_string(&p.key_enc_alg.oid)),
            encrypted_key: None,
        },
        RecipientInfo::Ori(_) => RecipientSummary {
            kind: RecipientKind::Other,
            ids: Vec::new(),
            key_encryption_algorithm: None,
            encrypted_key: None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_and_oversized_input_is_refused() {
        assert_eq!(
            parse_content_info(&[]),
            Err(CmsError::Encoding(BerError::Truncated))
        );
        assert_eq!(parse_content_info(&[0x30, 0x00]), Err(CmsError::Malformed));
        assert_eq!(
            parse_content_info(&vec![0; MAX_CMS_BYTES + 1]),
            Err(CmsError::TooLarge)
        );
    }

    #[test]
    fn an_unknown_content_type_is_classified_as_other() -> Result<(), Box<dyn std::error::Error>> {
        // ContentInfo { 1.2.3.4, [0] NULL }
        let input = [
            0x30, 0x09, 0x06, 0x03, 0x2a, 0x03, 0x04, 0xa0, 0x02, 0x05, 0x00,
        ];
        assert_eq!(
            parse_content_info(&input)?,
            CmsContent::Other("1.2.3.4".into())
        );
        Ok(())
    }
}
