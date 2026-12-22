//! Building the CMS of an outgoing S/MIME message (#668, RFC 8551): a detached SignedData
//! (RFC 5652 §5) and an EnvelopedData (§6) or AuthEnvelopedData (RFC 5083, AES-GCM per RFC 5084).
//!
//! The private-key operation is the platform's ([`SmimeKeyOps::sign`]): this module hashes the
//! signed attributes and hands over the digest only, never a DigestInfo (the keystore adds that
//! for RSA). Encrypting is a public-key operation and runs here, with a fresh content key and IV
//! from the OS CSPRNG for every message; the content key is wiped when it drops.
//!
//! The DER is written by hand, small and fixed in shape, so what is hashed is exactly what is
//! sent: the signed attributes are encoded once as the SET OF that is hashed (RFC 5652 §5.4) and
//! those same bytes go into the SignerInfo with the [0] tag. Every SET OF is sorted (X.690
//! §11.6). Nothing here logs or keeps the content, and no error carries it.

use aes_gcm::aead::rand_core::RngCore;
use aes_gcm::aead::{AeadInPlace, KeyInit, OsRng};
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockEncryptMut, KeyIvInit};
use der::asn1::ObjectIdentifier;
use der::{Decode, Encode};
use rsa::pkcs8::DecodePublicKey;
use rsa::{Oaep, Pkcs1v15Encrypt, RsaPublicKey};
use sha2::{Digest, Sha256, Sha384};
use zeroize::Zeroizing;

use crate::cert::{CertInfo, PublicKeyAlgorithm, SmimeCapability};
use crate::key_ops::{KeyOpsError, KeyTransport, SignatureAlgorithm, SmimeKeyOps};
use crate::{MAX_CERTS_PER_MESSAGE, MAX_CMS_BYTES};

// The OIDs this module writes. #2423 adds `pub(crate)` ones to cms.rs, ess.rs and
// cms_enveloped.rs; these point at them once it has merged (#668 spec, "How to avoid conflicts").
const ID_DATA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.1");
const ID_SIGNED_DATA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.2");
const ID_ENVELOPED_DATA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.3");
const ID_AUTH_ENVELOPED_DATA: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.1.23");
const CONTENT_TYPE: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.3");
const MESSAGE_DIGEST: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.4");
const SIGNING_TIME: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.5");
const SMIME_CAPABILITIES: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.15");
const SIGNING_CERTIFICATE_V2: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.16.2.47");
const SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.1");
const SHA384: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.2");
const SHA256_WITH_RSA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.11");
const ECDSA_WITH_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");
const ECDSA_WITH_SHA384: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.3");
const RSA_ENCRYPTION: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1");
const RSAES_OAEP: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.7");
const ID_MGF1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.8");
const AES128_CBC: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.2");
const AES256_CBC: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.42");
const AES256_GCM: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.46");

/// The largest content [`build_signed_detached`] and [`build_enveloped`] take: what comes out
/// must still be under [`MAX_CMS_BYTES`], the most the reader parses, with room for the
/// certificates, recipient infos and padding.
pub const MAX_BUILD_CONTENT_BYTES: usize = MAX_CMS_BYTES - 1024 * 1024;

/// The most recipients [`build_enveloped`] encrypts to: [`crate::MAX_RECIPIENTS`], the reading
/// cap, so a message built here can be read here.
pub const MAX_BUILD_RECIPIENTS: usize = crate::MAX_RECIPIENTS;

/// The GCM nonce length written (RFC 5084 §3.2 recommends 12).
const GCM_NONCE_LEN: usize = 12;
/// The GCM tag length written: 16, the only one the reader accepts.
const GCM_TAG_LEN: u8 = 16;

/// Why a CMS couldn't be built. No variant carries content, key material or certificate bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CmsBuildError {
    /// The signer's certificate has a key this release doesn't sign with.
    #[error("the signing certificate's key type isn't supported")]
    UnsupportedSigner,
    /// The keystore refused or failed the signature.
    #[error(transparent)]
    KeyOps(#[from] KeyOpsError),
    /// Recipient `index` can't be encrypted to: no RSA key, or its key usage rules it out.
    #[error("recipient {index} can't be encrypted to")]
    NotEncryptable {
        /// The recipient's position in the list given.
        index: usize,
    },
    /// Recipient `index` has an RSA key under 2048 bits: read, never sent to (ADR 0015).
    #[error("recipient {index} has a key too weak to send with")]
    WeakKey {
        /// The recipient's position in the list given.
        index: usize,
    },
    /// No recipient was given.
    #[error("no recipients")]
    NoRecipients,
    /// More recipients than [`MAX_BUILD_RECIPIENTS`].
    #[error("more than {max} recipients")]
    TooManyRecipients {
        /// The limit.
        max: usize,
    },
    /// The content is over [`MAX_BUILD_CONTENT_BYTES`].
    #[error("the content is larger than {max} bytes")]
    TooLarge {
        /// The limit.
        max: usize,
    },
    /// The OS random number generator failed: nothing is encrypted with a weak key.
    #[error("no random numbers")]
    Random,
    /// A certificate couldn't be read again, or a value couldn't be encoded.
    #[error("encoding failed")]
    Encoding,
}

/// A detached signature, with the `micalg` its `multipart/signed` names (RFC 8551 §3.5.3.2).
#[derive(Clone, PartialEq, Eq)]
pub struct SignedCms {
    /// The ContentInfo of the SignedData, DER.
    pub der: Vec<u8>,
    /// `sha-256` or `sha-384`.
    pub micalg: &'static str,
}

impl std::fmt::Debug for SignedCms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignedCms")
            .field("der", &self.der.len())
            .field("micalg", &self.micalg)
            .finish()
    }
}

/// The content cipher of an envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentCipher {
    /// AES-256-CBC in an EnvelopedData: what every client reads.
    Aes256Cbc,
    /// AES-256-GCM in an AuthEnvelopedData (RFC 5083, RFC 5084): only when every recipient
    /// advertises it ([`advertises_aes256_gcm`]).
    Aes256Gcm,
}

/// One recipient of an envelope.
#[derive(Debug, Clone, Copy)]
pub struct EnvelopeRecipient<'a> {
    /// Its certificate: an RSA key that may be encrypted to.
    pub certificate: &'a CertInfo,
    /// How the content key is wrapped for it. The sender's own copy is always
    /// [`KeyTransport::Pkcs1v15`], the padding every Android keystore decrypts.
    pub transport: KeyTransport,
}

/// The digest a signer's key type signs with.
#[derive(Clone, Copy)]
enum Hash {
    Sha256,
    Sha384,
}

impl Hash {
    fn digest(self, bytes: &[u8]) -> Vec<u8> {
        match self {
            Hash::Sha256 => Sha256::digest(bytes).to_vec(),
            Hash::Sha384 => Sha384::digest(bytes).to_vec(),
        }
    }

    fn oid(self) -> ObjectIdentifier {
        match self {
            Hash::Sha256 => SHA256,
            Hash::Sha384 => SHA384,
        }
    }

    fn micalg(self) -> &'static str {
        match self {
            Hash::Sha256 => "sha-256",
            Hash::Sha384 => "sha-384",
        }
    }
}

/// A detached CMS SignedData over `content` (RFC 5652 §5, RFC 8551 §3.5.3), signed through
/// `key_ops` with the key under `own_key_alias`, whose certificate is `signer`.
///
/// The digest is SHA-256 for RSA and P-256 keys and SHA-384 for P-384 (RFC 5753 §7.1.1); the
/// signed attributes are contentType, messageDigest, signingTime (`now`, unix seconds),
/// SMIMECapabilities (what this app reads) and ESS signingCertificateV2 naming `signer`. The
/// certificates carried are `signer` and those of `chain` that aren't self-signed (a root is
/// never sent), up to [`MAX_CERTS_PER_MESSAGE`].
///
/// `content` is signed as given: the caller passes the canonical (CRLF, transfer-encoded) MIME
/// entity that goes first in the `multipart/signed`.
pub fn build_signed_detached(
    content: &[u8],
    signer: &CertInfo,
    chain: &[CertInfo],
    own_key_alias: &str,
    key_ops: &dyn SmimeKeyOps,
    now: i64,
) -> Result<SignedCms, CmsBuildError> {
    if content.len() > MAX_BUILD_CONTENT_BYTES {
        return Err(CmsBuildError::TooLarge {
            max: MAX_BUILD_CONTENT_BYTES,
        });
    }
    let (hash, algorithm, signature_oid) = match signer.key.algorithm {
        PublicKeyAlgorithm::Rsa => (
            Hash::Sha256,
            SignatureAlgorithm::RsaPkcs1Sha256,
            SHA256_WITH_RSA,
        ),
        PublicKeyAlgorithm::EcdsaP256 => (
            Hash::Sha256,
            SignatureAlgorithm::EcdsaSha256,
            ECDSA_WITH_SHA256,
        ),
        PublicKeyAlgorithm::EcdsaP384 => (
            Hash::Sha384,
            SignatureAlgorithm::EcdsaSha384,
            ECDSA_WITH_SHA384,
        ),
        PublicKeyAlgorithm::Unsupported(_) => return Err(CmsBuildError::UnsupportedSigner),
    };
    let digest_algorithm = algorithm_identifier(hash.oid(), None);

    // The signed attributes, as the SET OF that is hashed (RFC 5652 §5.4).
    let attributes = vec![
        attribute(CONTENT_TYPE, &oid(ID_DATA)),
        attribute(MESSAGE_DIGEST, &tlv(0x04, &hash.digest(content))),
        attribute(SIGNING_TIME, &signing_time(now)?),
        attribute(SMIME_CAPABILITIES, &own_capabilities()),
        attribute(SIGNING_CERTIFICATE_V2, &signing_certificate_v2(signer)),
    ];
    let signed_attributes = set_of(attributes);
    let digest = hash.digest(&signed_attributes);
    let signature = key_ops.sign(own_key_alias, algorithm, &digest)?;

    // The same bytes, re-tagged [0] IMPLICIT: never encoded again.
    let mut signed_attributes_field = signed_attributes;
    if let Some(tag) = signed_attributes_field.first_mut() {
        *tag = 0xA0;
    }
    let signature_algorithm = match signer.key.algorithm {
        // sha256WithRSAEncryption takes a NULL (RFC 4055 §5).
        PublicKeyAlgorithm::Rsa => algorithm_identifier(signature_oid, Some(&[0x05, 0x00])),
        // ecdsa-with-SHA* takes none (RFC 5758 §3.2).
        _ => algorithm_identifier(signature_oid, None),
    };
    let signer_info = sequence(&[
        &integer(1),
        &issuer_and_serial(signer),
        &digest_algorithm,
        &signed_attributes_field,
        &signature_algorithm,
        &tlv(0x04, &signature),
    ]);

    let mut certificates: Vec<Vec<u8>> = vec![signer.der.clone()];
    for c in chain {
        if certificates.len() >= MAX_CERTS_PER_MESSAGE {
            break;
        }
        let self_signed = c.issuer_der == subject_der(c)?;
        if !self_signed && !certificates.contains(&c.der) {
            certificates.push(c.der.clone());
        }
    }
    let mut certificates_field = set_of(certificates);
    if let Some(tag) = certificates_field.first_mut() {
        // [0] IMPLICIT CertificateSet.
        *tag = 0xA0;
    }

    let signed_data = sequence(&[
        // Version 1: issuerAndSerialNumber, id-data content, no other certificate types (§5.1).
        &integer(1),
        &set_of(vec![digest_algorithm]),
        // Detached: the encapsulated content has no eContent (§5.2).
        &sequence(&[&oid(ID_DATA)]),
        &certificates_field,
        &set_of(vec![signer_info]),
    ]);
    Ok(SignedCms {
        der: content_info(ID_SIGNED_DATA, &signed_data),
        micalg: hash.micalg(),
    })
}

/// An EnvelopedData (AES-256-CBC) or AuthEnvelopedData (AES-256-GCM) of `plaintext` for
/// `recipients` (RFC 5652 §6, RFC 5083), as a ContentInfo, DER. Each recipient gets a
/// KeyTransRecipientInfo naming its certificate by issuerAndSerialNumber, with the content key
/// wrapped under its RSA key with its [`EnvelopeRecipient::transport`].
///
/// A recipient that isn't an RSA key that may be encrypted to is
/// [`CmsBuildError::NotEncryptable`]; an RSA key under 2048 bits is [`CmsBuildError::WeakKey`].
/// Nothing is encrypted until every recipient has been checked.
pub fn build_enveloped(
    plaintext: &[u8],
    recipients: &[EnvelopeRecipient<'_>],
    cipher: ContentCipher,
) -> Result<Vec<u8>, CmsBuildError> {
    if plaintext.len() > MAX_BUILD_CONTENT_BYTES {
        return Err(CmsBuildError::TooLarge {
            max: MAX_BUILD_CONTENT_BYTES,
        });
    }
    if recipients.is_empty() {
        return Err(CmsBuildError::NoRecipients);
    }
    if recipients.len() > MAX_BUILD_RECIPIENTS {
        return Err(CmsBuildError::TooManyRecipients {
            max: MAX_BUILD_RECIPIENTS,
        });
    }
    let mut keys = Vec::with_capacity(recipients.len());
    for (index, r) in recipients.iter().enumerate() {
        keys.push(recipient_key(r.certificate, index)?);
    }

    let mut content_key = Zeroizing::new(vec![0u8; 32]);
    random(&mut content_key)?;

    let mut infos = Vec::with_capacity(recipients.len());
    for (r, key) in recipients.iter().zip(&keys) {
        infos.push(key_trans_recipient_info(r, key, &content_key)?);
    }
    let recipient_infos = set_of(infos);

    match cipher {
        ContentCipher::Aes256Cbc => {
            let mut iv = [0u8; 16];
            random(&mut iv)?;
            let encryptor = cbc::Encryptor::<aes::Aes256>::new_from_slices(&content_key, &iv)
                .map_err(|_| CmsBuildError::Encoding)?;
            let ciphertext = encryptor.encrypt_padded_vec_mut::<Pkcs7>(plaintext);
            let encrypted_content_info = sequence(&[
                &oid(ID_DATA),
                &algorithm_identifier(AES256_CBC, Some(&tlv(0x04, &iv))),
                // [0] IMPLICIT EncryptedContent, primitive.
                &tlv(0x80, &ciphertext),
            ]);
            let enveloped = sequence(&[
                // Version 0: key transport recipients only, no originatorInfo or attributes.
                &integer(0),
                &recipient_infos,
                &encrypted_content_info,
            ]);
            Ok(content_info(ID_ENVELOPED_DATA, &enveloped))
        }
        ContentCipher::Aes256Gcm => {
            let mut nonce = [0u8; GCM_NONCE_LEN];
            random(&mut nonce)?;
            let gcm = aes_gcm::Aes256Gcm::new_from_slice(&content_key)
                .map_err(|_| CmsBuildError::Encoding)?;
            let mut buffer = plaintext.to_vec();
            // No authAttrs, so no additional authenticated data (RFC 5083 §2.1).
            let tag = gcm
                .encrypt_in_place_detached(aes_gcm::Nonce::from_slice(&nonce), b"", &mut buffer)
                .map_err(|_| CmsBuildError::Encoding)?;
            // GCMParameters ::= SEQUENCE { aes-nonce, aes-ICVlen DEFAULT 12 }: 16 is written.
            let parameters = sequence(&[&tlv(0x04, &nonce), &integer(GCM_TAG_LEN)]);
            let encrypted_content_info = sequence(&[
                &oid(ID_DATA),
                &algorithm_identifier(AES256_GCM, Some(&parameters)),
                &tlv(0x80, &buffer),
            ]);
            let enveloped = sequence(&[
                &integer(0),
                &recipient_infos,
                &encrypted_content_info,
                &tlv(0x04, tag.as_slice()),
            ]);
            Ok(content_info(ID_AUTH_ENVELOPED_DATA, &enveloped))
        }
    }
}

/// Whether `capabilities` (a certificate's SMIMECapabilities, RFC 8551 §2.5.2) list AES-256-GCM.
pub fn advertises_aes256_gcm(capabilities: &[SmimeCapability]) -> bool {
    let wanted = AES256_GCM.to_string();
    capabilities.iter().any(|c| c.oid == wanted)
}

/// Whether `capabilities` list RSAES-OAEP with SHA-256 and MGF1-SHA-256 (RFC 4055 §4.1): OAEP
/// with no parameters means SHA-1, which isn't what [`KeyTransport::OaepSha256`] writes.
pub fn advertises_oaep_sha256(capabilities: &[SmimeCapability]) -> bool {
    let wanted = RSAES_OAEP.to_string();
    capabilities.iter().any(|c| {
        c.oid == wanted
            && c.parameters
                .as_deref()
                .is_some_and(|p| oaep_sha256_parameters(p) == Some(true))
    })
}

/// Whether DER `parameters` are RSAES-OAEP-params naming SHA-256 for the hash and the mask, with
/// the empty label. `None` when they don't parse.
fn oaep_sha256_parameters(parameters: &[u8]) -> Option<bool> {
    let params = rsa::pkcs1::RsaOaepParams::from_der(parameters).ok()?;
    let mgf_hash = params.mask_gen.parameters.as_ref().map(|p| p.oid);
    let empty_label = params
        .p_source
        .parameters
        .is_some_and(|p| p.value().is_empty());
    Some(
        params.hash.oid == SHA256
            && params.mask_gen.oid == ID_MGF1
            && mgf_hash == Some(SHA256)
            && empty_label,
    )
}

/// Whether [`build_enveloped`] can encrypt to `certificate`: an RSA key of 2048 to 4096 bits in a
/// certificate that allows key encipherment. A caller checks it before asking for a signature, so
/// a recipient it refuses counts as one with no usable certificate.
#[must_use]
pub fn can_encrypt_to(certificate: &CertInfo) -> bool {
    recipient_key(certificate, 0).is_ok()
}

/// The RSA public key of recipient `index`, refusing what Mailcrane doesn't encrypt to.
fn recipient_key(certificate: &CertInfo, index: usize) -> Result<RsaPublicKey, CmsBuildError> {
    if certificate.key.algorithm != PublicKeyAlgorithm::Rsa || !certificate.can_encrypt {
        return Err(CmsBuildError::NotEncryptable { index });
    }
    if certificate.key.weak {
        return Err(CmsBuildError::WeakKey { index });
    }
    let parsed =
        x509_cert::Certificate::from_der(&certificate.der).map_err(|_| CmsBuildError::Encoding)?;
    let spki = parsed
        .tbs_certificate
        .subject_public_key_info
        .to_der()
        .map_err(|_| CmsBuildError::Encoding)?;
    // The rsa crate refuses keys over 4096 bits: such a recipient can't be encrypted to here.
    RsaPublicKey::from_public_key_der(&spki).map_err(|_| CmsBuildError::NotEncryptable { index })
}

/// A KeyTransRecipientInfo (RFC 5652 §6.2.1), version 0 (issuerAndSerialNumber).
fn key_trans_recipient_info(
    recipient: &EnvelopeRecipient<'_>,
    key: &RsaPublicKey,
    content_key: &[u8],
) -> Result<Vec<u8>, CmsBuildError> {
    let mut rng = OsRng;
    let (algorithm, encrypted) = match recipient.transport {
        KeyTransport::Pkcs1v15 => (
            algorithm_identifier(RSA_ENCRYPTION, Some(&[0x05, 0x00])),
            key.encrypt(&mut rng, Pkcs1v15Encrypt, content_key),
        ),
        KeyTransport::OaepSha256 => (
            algorithm_identifier(RSAES_OAEP, Some(&oaep_sha256_params())),
            key.encrypt(&mut rng, Oaep::new::<Sha256>(), content_key),
        ),
        KeyTransport::OaepSha1 => (
            // RSAES-OAEP-params with every default (SHA-1, MGF1-SHA-1, empty label): an empty
            // SEQUENCE (RFC 4055 §4.1).
            algorithm_identifier(RSAES_OAEP, Some(&sequence(&[]))),
            key.encrypt(&mut rng, Oaep::new::<sha1::Sha1>(), content_key),
        ),
    };
    let encrypted = encrypted.map_err(|_| CmsBuildError::Random)?;
    Ok(sequence(&[
        &integer(0),
        &issuer_and_serial(recipient.certificate),
        &algorithm,
        &tlv(0x04, &encrypted),
    ]))
}

/// RSAES-OAEP-params for SHA-256 (RFC 4055 §4.1): the hash and MGF1's hash are SHA-256 with NULL
/// parameters (§2.1), the label is the default empty one and so left out (X.690 §11.5).
fn oaep_sha256_params() -> Vec<u8> {
    let sha256 = algorithm_identifier(SHA256, Some(&[0x05, 0x00]));
    let mgf1 = algorithm_identifier(ID_MGF1, Some(&sha256));
    sequence(&[&tlv(0xA0, &sha256), &tlv(0xA1, &mgf1)])
}

/// The SMIMECapabilities this app sends (RFC 8551 §2.5.2), strongest first: what it decrypts.
fn own_capabilities() -> Vec<u8> {
    sequence(&[
        &sequence(&[&oid(AES256_GCM)]),
        &sequence(&[&oid(AES256_CBC)]),
        &sequence(&[&oid(AES128_CBC)]),
        &sequence(&[&oid(RSAES_OAEP), &oaep_sha256_params()]),
        &sequence(&[&oid(RSA_ENCRYPTION)]),
    ])
}

/// SigningCertificateV2 (RFC 5035 §3) with one ESSCertIDv2 for `signer`: its SHA-256 hash (the
/// default hashAlgorithm, so left out). The OPTIONAL issuerSerial is left out too: the hash alone
/// binds the certificate, and its GeneralNames would nest the issuer's Name 17 levels deep, past
/// what Mailcrane's own reader (and other bounded readers) parse (`MAX_DEPTH`).
fn signing_certificate_v2(signer: &CertInfo) -> Vec<u8> {
    let cert_hash = Sha256::digest(&signer.der);
    let ess_cert_id = sequence(&[&tlv(0x04, &cert_hash)]);
    sequence(&[&sequence(&[&ess_cert_id])])
}

/// signingTime (RFC 5652 §11.3): UTCTime from 1950 to 2049, GeneralizedTime otherwise.
fn signing_time(now: i64) -> Result<Vec<u8>, CmsBuildError> {
    let seconds = u64::try_from(now).map_err(|_| CmsBuildError::Encoding)?;
    let duration = std::time::Duration::from_secs(seconds);
    match der::asn1::UtcTime::from_unix_duration(duration) {
        Ok(t) => t.to_der().map_err(|_| CmsBuildError::Encoding),
        Err(_) => der::asn1::GeneralizedTime::from_unix_duration(duration)
            .and_then(|t| t.to_der())
            .map_err(|_| CmsBuildError::Encoding),
    }
}

/// The certificates of `pool` on `leaf`'s certification paths, for a signature to carry
/// (RFC 5652 §5.1, #2430): from the leaf, every certificate whose subject is the issuer of one
/// already taken (so an expired and a renewed copy of an intermediate both go, and a CA that two
/// issuers signed is followed up both branches), and so on up. A self-signed certificate (a root)
/// is never sent and leads nowhere, but it doesn't stop the walk: a cross-signed copy of the same
/// CA is still taken and followed, whichever comes first in `pool` (#2662 review). Anything else in
/// `pool` (an old leaf, another person's certificate a `.p12` export bundled) is never carried.
/// Names are compared as DER, as `build_signed_detached` does; no certificate is taken twice, each
/// issuer name is looked up once (so a loop of cross-signatures ends), and at most
/// `MAX_CERTS_PER_MESSAGE - 1` are returned, so with the leaf the set fits one message.
pub fn certification_path(leaf: &CertInfo, pool: &[CertInfo]) -> Vec<CertInfo> {
    let nodes: Vec<PathNode<'_>> = pool
        .iter()
        .map(|c| PathNode {
            der: &c.der,
            issuer: &c.issuer_der,
            subject: subject_der(c).ok(),
        })
        .collect();
    path_indices(
        &leaf.der,
        &leaf.issuer_der,
        &nodes,
        MAX_CERTS_PER_MESSAGE - 1,
    )
    .into_iter()
    .map(|i| pool[i].clone())
    .collect()
}

/// A certificate as [`path_indices`] sees it: its bytes, issuer and subject (DER).
struct PathNode<'a> {
    der: &'a [u8],
    issuer: &'a [u8],
    subject: Option<Vec<u8>>,
}

/// The indices of `nodes` on the certification paths up from a leaf (`leaf_der`, issued by
/// `leaf_issuer`), breadth first, at most `cap` ([`certification_path`]).
fn path_indices(
    leaf_der: &[u8],
    leaf_issuer: &[u8],
    nodes: &[PathNode<'_>],
    cap: usize,
) -> Vec<usize> {
    let mut taken: Vec<usize> = Vec::new();
    let mut asked: Vec<&[u8]> = vec![leaf_issuer];
    let mut queue = std::collections::VecDeque::from([leaf_issuer]);
    while let Some(issuer) = queue.pop_front() {
        for (i, node) in nodes.iter().enumerate() {
            let Some(subject) = node.subject.as_deref() else {
                continue;
            };
            if subject != issuer
                || node.der == leaf_der
                || taken.iter().any(|&t| nodes[t].der == node.der)
            {
                continue;
            }
            if node.issuer == subject {
                // Self-signed: a root, never sent; a cross-signed copy may still follow.
                continue;
            }
            if taken.len() >= cap {
                return taken;
            }
            taken.push(i);
            if !asked.contains(&node.issuer) {
                asked.push(node.issuer);
                queue.push_back(node.issuer);
            }
        }
    }
    taken
}

/// The subject Name of `certificate`, DER.
fn subject_der(certificate: &CertInfo) -> Result<Vec<u8>, CmsBuildError> {
    x509_cert::Certificate::from_der(&certificate.der)
        .ok()
        .and_then(|c| c.tbs_certificate.subject.to_der().ok())
        .ok_or(CmsBuildError::Encoding)
}

/// IssuerAndSerialNumber (RFC 5652 §10.2.4).
fn issuer_and_serial(certificate: &CertInfo) -> Vec<u8> {
    sequence(&[&certificate.issuer_der, &tlv(0x02, &certificate.serial)])
}

/// Fills `out` from the OS CSPRNG.
fn random(out: &mut [u8]) -> Result<(), CmsBuildError> {
    OsRng.try_fill_bytes(out).map_err(|_| CmsBuildError::Random)
}

fn content_info(content_type: ObjectIdentifier, content: &[u8]) -> Vec<u8> {
    sequence(&[&oid(content_type), &tlv(0xA0, content)])
}

fn attribute(kind: ObjectIdentifier, value: &[u8]) -> Vec<u8> {
    sequence(&[&oid(kind), &tlv(0x31, value)])
}

fn algorithm_identifier(algorithm: ObjectIdentifier, parameters: Option<&[u8]>) -> Vec<u8> {
    match parameters {
        Some(p) => sequence(&[&oid(algorithm), p]),
        None => sequence(&[&oid(algorithm)]),
    }
}

fn oid(oid: ObjectIdentifier) -> Vec<u8> {
    tlv(0x06, oid.as_bytes())
}

/// A small non-negative INTEGER.
fn integer(value: u8) -> Vec<u8> {
    if value >= 0x80 {
        tlv(0x02, &[0x00, value])
    } else {
        tlv(0x02, &[value])
    }
}

fn sequence(parts: &[&[u8]]) -> Vec<u8> {
    tlv(0x30, &parts.concat())
}

/// A DER SET OF: its members sorted by their encodings (X.690 §11.6).
fn set_of(mut members: Vec<Vec<u8>>) -> Vec<u8> {
    members.sort();
    tlv(0x31, &members.concat())
}

/// One DER element: `tag`, the definite length, `content`.
fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let len = content.len();
    let mut out = Vec::with_capacity(len.saturating_add(6));
    out.push(tag);
    if len < 0x80 {
        // Fits: under 0x80.
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().take_while(|b| **b == 0).count();
        let significant = bytes.get(skip..).unwrap_or_default();
        // At most 8 bytes of length.
        out.push(0x80 | significant.len() as u8);
        out.extend_from_slice(significant);
    }
    out.extend_from_slice(content);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A certificate `der`, of `subject`, signed by `issuer`, for [`path_indices`].
    fn node<'a>(der: &'a [u8], subject: &[u8], issuer: &'a [u8]) -> PathNode<'a> {
        PathNode {
            der,
            issuer,
            subject: Some(subject.to_vec()),
        }
    }

    /// #2662 review: a CA that has a self-signed copy and a copy cross-signed by another root
    /// gives the same path whichever comes first: the cross-signed copy is carried, the roots are
    /// not, and a certificate off the path isn't either.
    #[test]
    fn a_cross_signed_ca_is_carried_whichever_copy_comes_first() {
        let self_signed = node(b"ca-self", b"CA", b"CA");
        let cross = node(b"ca-cross", b"CA", b"OLD");
        let inter = node(b"inter", b"INTER", b"CA");
        let old_root = node(b"old-root", b"OLD", b"OLD");
        let other = node(b"other", b"BOB", b"INTER");
        for order in [
            vec![&self_signed, &cross, &inter, &old_root, &other],
            vec![&cross, &self_signed, &old_root, &other, &inter],
        ] {
            let nodes: Vec<PathNode<'_>> = order
                .into_iter()
                .map(|n| node(n.der, n.subject.as_deref().unwrap(), n.issuer))
                .collect();
            let mut carried: Vec<&[u8]> = path_indices(b"leaf", b"INTER", &nodes, 15)
                .into_iter()
                .map(|i| nodes[i].der)
                .collect();
            carried.sort_unstable();
            assert_eq!(carried, [&b"ca-cross"[..], b"inter"]);
        }
    }

    /// #2662 review: a CA two issuers signed is followed up both branches; a loop of
    /// cross-signatures ends; the cap holds.
    #[test]
    fn every_branch_is_followed_and_a_loop_ends() {
        let nodes = [
            node(b"inter-1", b"INTER", b"A"),
            node(b"inter-2", b"INTER", b"B"),
            node(b"a", b"A", b"B"),
            node(b"b", b"B", b"A"),
        ];
        let mut carried: Vec<&[u8]> = path_indices(b"leaf", b"INTER", &nodes, 15)
            .into_iter()
            .map(|i| nodes[i].der)
            .collect();
        carried.sort_unstable();
        assert_eq!(carried, [&b"a"[..], b"b", b"inter-1", b"inter-2"]);
        assert_eq!(path_indices(b"leaf", b"INTER", &nodes, 2), [0, 1]);
    }

    #[test]
    fn lengths_are_minimal_definite_form() {
        assert_eq!(tlv(0x04, &[]), vec![0x04, 0x00]);
        assert_eq!(tlv(0x04, &[0; 0x7f])[..2], [0x04, 0x7f]);
        assert_eq!(tlv(0x04, &[0; 0x80])[..3], [0x04, 0x81, 0x80]);
        assert_eq!(tlv(0x04, &[0; 0x100])[..4], [0x04, 0x82, 0x01, 0x00]);
        assert_eq!(
            tlv(0x04, &[0; 0x1_0000])[..5],
            [0x04, 0x83, 0x01, 0x00, 0x00]
        );
    }

    #[test]
    fn a_set_of_is_sorted() {
        let set = set_of(vec![vec![0x04, 0x01, 0x02], vec![0x04, 0x01, 0x01]]);
        assert_eq!(set, vec![0x31, 0x06, 0x04, 0x01, 0x01, 0x04, 0x01, 0x02]);
    }

    #[test]
    fn integers_stay_positive() {
        assert_eq!(integer(1), vec![0x02, 0x01, 0x01]);
        assert_eq!(integer(0x80), vec![0x02, 0x02, 0x00, 0x80]);
    }

    #[test]
    fn the_oaep_parameters_written_are_read_as_sha256() {
        assert_eq!(oaep_sha256_parameters(&oaep_sha256_params()), Some(true));
        assert_eq!(oaep_sha256_parameters(&sequence(&[])), Some(false));
        assert_eq!(oaep_sha256_parameters(b"junk"), None);
    }

    #[test]
    fn our_capabilities_parse_and_advertise_gcm_and_oaep_sha256() {
        let caps = crate::parse_smime_capabilities(&own_capabilities());
        assert!(caps.is_ok(), "{caps:?}");
        let caps = caps.unwrap_or_default();
        assert_eq!(caps.len(), 5);
        assert!(advertises_aes256_gcm(&caps));
        assert!(advertises_oaep_sha256(&caps));
    }

    #[test]
    fn signing_time_switches_to_generalized_time_after_2049() {
        // 2026-12-18T00:00:00Z: UTCTime.
        assert_eq!(
            signing_time(1_797_552_000)
                .ok()
                .and_then(|t| t.first().copied()),
            Some(0x17)
        );
        // 2050-01-01T00:00:00Z: GeneralizedTime.
        assert_eq!(
            signing_time(2_524_608_000)
                .ok()
                .and_then(|t| t.first().copied()),
            Some(0x18)
        );
        assert_eq!(signing_time(-1), Err(CmsBuildError::Encoding));
    }
}
