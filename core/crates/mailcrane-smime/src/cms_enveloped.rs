//! Decrypting CMS enveloped-data (RFC 5652 §6) and authEnveloped-data (RFC 5083).
//!
//! The content key comes from the platform keystore ([`SmimeKeyOps::decrypt_key_transport`]),
//! for a key-transport recipient that names one of the account's own certificates. The content
//! is AES-CBC (enveloped-data: no integrity, the caller applies the EFAIL rules) or AES-GCM
//! (authEnveloped-data: the tag is checked before any plaintext leaves this module).
//!
//! **No padding oracle (Bleichenbacher, MMA; RFC 3218 §2.3).** When the keystore can't unwrap
//! the content key for a reason the sender controls (bad padding, a key of the wrong length),
//! decryption carries on with a random key of the right length, runs the content decryption in
//! full, and fails the same way a corrupted ciphertext fails: [`DecryptError::Malformed`] for
//! CBC, [`DecryptError::NotIntegrityProtected`] for GCM. Only the keystore's own states (no key,
//! invalidated, authentication needed), which the sender can't influence, are told apart.

use aes_gcm::aead::rand_core::RngCore;
use aes_gcm::aead::{AeadInPlace, OsRng};
use aes_gcm::{Aes128Gcm, Aes256Gcm, KeyInit, Nonce, Tag as GcmTag};
use cbc::cipher::block_padding::Pkcs7;
use cbc::cipher::{BlockDecryptMut, KeyIvInit};
use cms::content_info::ContentInfo;
use cms::enveloped_data::{KeyAgreeRecipientIdentifier, RecipientIdentifier, RecipientInfo};
use der::asn1::ObjectIdentifier;
use der::{Any, Decode, Encode, Tag, TagNumber, Tagged};
use rsa::pkcs1::RsaOaepParams;
use spki::AlgorithmIdentifierOwned;
use thiserror::Error;
use zeroize::Zeroizing;

use crate::ber::{self, BerError};
use crate::cert::CertInfo;
use crate::cms::{
    identifier_from_issuer_serial, members, CmsError, CmsIdentifier, CONTEXT_0, CONTEXT_1,
    ID_AUTH_ENVELOPED_DATA, ID_COMPRESSED_DATA, ID_ENVELOPED_DATA, ID_SIGNED_DATA,
};
use crate::cms_signed::identifies;
use crate::key_ops::{KeyOpsError, KeyTransport, SmimeKeyOps};
use crate::{MAX_CMS_BYTES, MAX_RECIPIENTS};

const AES128_CBC: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.2");
const AES192_CBC: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.22");
const AES256_CBC: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.42");
const AES128_GCM: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.6");
const AES256_GCM: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.1.46");
const RSA_ENCRYPTION: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.1");
const RSAES_OAEP: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.7");
const ID_MGF1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.8");
const ID_P_SPECIFIED: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.9");
const SHA1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.14.3.2.26");
const SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.1");

/// The only tag length accepted for AES-GCM (RFC 5084 §3.2 allows shorter; every client sends
/// 16, and a short tag is a forgery surface).
const GCM_TAG_LEN: usize = 16;
/// The only nonce length accepted for AES-GCM (RFC 5084 §3.2 recommends 12).
const GCM_NONCE_LEN: usize = 12;
const AES_BLOCK: usize = 16;

/// One of the account's own certificates and the keystore alias of its private key.
#[derive(Debug, Clone, Copy)]
pub struct OwnKey<'a> {
    /// The certificate, parsed.
    pub certificate: &'a CertInfo,
    /// The keystore alias (`mailcrane_core::smime::key_alias`).
    pub alias: &'a str,
}

/// A decrypted CMS content.
pub struct Decrypted {
    /// The plaintext: a MIME entity (RFC 8551 §3.3).
    pub content: Zeroizing<Vec<u8>>,
    /// authEnveloped-data whose tag verified; `false` for CBC, which has no integrity.
    pub authenticated: bool,
}

impl std::fmt::Debug for Decrypted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decrypted")
            .field("content_len", &self.content.len())
            .field("authenticated", &self.authenticated)
            .finish()
    }
}

/// Why a CMS message couldn't be decrypted. Never carries input or key bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum DecryptError {
    /// No recipient names one of the account's own certificates.
    #[error("not encrypted to this account")]
    NotARecipient,
    /// A recipient names an own certificate, but its key is gone or was invalidated.
    #[error("the private key is unavailable")]
    KeysUnavailable,
    /// The key needs the user to authenticate first.
    #[error("authentication required")]
    AuthenticationRequired,
    /// authEnveloped-data whose tag doesn't verify.
    #[error("integrity check failed")]
    NotIntegrityProtected,
    /// Unreadable structure, a content that doesn't decrypt or unpad, or a key the keystore
    /// couldn't unwrap (indistinguishably; see the module documentation).
    #[error("CMS message malformed")]
    Malformed,
    /// A size, depth or count limit.
    #[error("CMS message over a limit")]
    OverLimit,
    /// An algorithm or recipient kind this release doesn't decrypt (3DES, RC2, AES-192-GCM, key
    /// agreement, compressed-data).
    #[error("unsupported algorithm")]
    Unsupported,
    /// The message is signed-data, not encrypted: verify it as opaque signed-data instead.
    #[error("signed-data, not enveloped-data")]
    SignedData,
}

impl From<CmsError> for DecryptError {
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

fn from_ber(e: BerError) -> DecryptError {
    match e {
        BerError::TooLarge | BerError::TooDeep | BerError::TooManyElements => {
            DecryptError::OverLimit
        }
        _ => DecryptError::Malformed,
    }
}

const CONTEXT_0_PRIMITIVE: Tag = Tag::ContextSpecific {
    constructed: false,
    number: TagNumber::N0,
};

/// The content cipher, with its parameters.
enum Cipher {
    Cbc { key_len: usize, iv: Vec<u8> },
    Gcm { key_len: usize, nonce: Vec<u8> },
}

impl Cipher {
    fn key_len(&self) -> usize {
        match self {
            Self::Cbc { key_len, .. } | Self::Gcm { key_len, .. } => *key_len,
        }
    }

    /// The failure a wrong key produces: what a forced random key must produce too.
    fn failure(&self) -> DecryptError {
        match self {
            Self::Cbc { .. } => DecryptError::Malformed,
            Self::Gcm { .. } => DecryptError::NotIntegrityProtected,
        }
    }
}

/// The parts of an (auth)enveloped-data the decryption needs.
struct Envelope {
    recipients: Vec<Any>,
    cipher: Cipher,
    ciphertext: Vec<u8>,
    /// GCM only: the tag and the additional authenticated data.
    mac: Vec<u8>,
    aad: Vec<u8>,
}

/// Decrypts an enveloped-data or authEnveloped-data, DER or BER, with the keys of `own`.
pub fn decrypt(
    cms: &[u8],
    own: &[OwnKey<'_>],
    ops: &dyn SmimeKeyOps,
) -> Result<Decrypted, DecryptError> {
    if cms.len() > MAX_CMS_BYTES {
        return Err(DecryptError::OverLimit);
    }
    let der = ber::to_der(cms, &ber::Limits::new(MAX_CMS_BYTES)).map_err(from_ber)?;
    let info = ContentInfo::from_der(&der).map_err(|_| DecryptError::Malformed)?;
    let body = info.content.to_der().map_err(|_| DecryptError::Malformed)?;
    let envelope = match info.content_type {
        ID_ENVELOPED_DATA => envelope(&body, false)?,
        ID_AUTH_ENVELOPED_DATA => envelope(&body, true)?,
        ID_SIGNED_DATA => return Err(DecryptError::SignedData),
        ID_COMPRESSED_DATA => return Err(DecryptError::Unsupported),
        _ => return Err(DecryptError::Malformed),
    };
    unwrap_and_decrypt(&envelope, own, ops)
}

fn envelope(body: &[u8], authenticated: bool) -> Result<Envelope, DecryptError> {
    let fields = Vec::<Any>::from_der(body).map_err(|_| DecryptError::Malformed)?;
    let mut fields = fields.iter();
    let version = fields.next().ok_or(DecryptError::Malformed)?;
    if version.tag() != Tag::Integer {
        return Err(DecryptError::Malformed);
    }
    let mut next = fields.next().ok_or(DecryptError::Malformed)?;
    if next.tag() == CONTEXT_0 {
        // originatorInfo: not read.
        next = fields.next().ok_or(DecryptError::Malformed)?;
    }
    if next.tag() != Tag::Set {
        return Err(DecryptError::Malformed);
    }
    let recipients = members(next)?;
    if recipients.len() > MAX_RECIPIENTS {
        return Err(DecryptError::OverLimit);
    }
    let content_info = fields.next().ok_or(DecryptError::Malformed)?;
    if content_info.tag() != Tag::Sequence {
        return Err(DecryptError::Malformed);
    }
    let parts = members(content_info)?;
    let algorithm = parts
        .get(1)
        .ok_or(DecryptError::Malformed)?
        .decode_as::<AlgorithmIdentifierOwned>()
        .map_err(|_| DecryptError::Malformed)?;
    let ciphertext = match parts.get(2) {
        Some(c) if c.tag() == CONTEXT_0_PRIMITIVE => c.value().to_vec(),
        // A streamed encryptedContent: a constructed [0] of OCTET STRING pieces.
        Some(c) if c.tag() == CONTEXT_0 => {
            let mut out = Vec::new();
            for piece in members(c)? {
                if piece.tag() != Tag::OctetString {
                    return Err(DecryptError::Malformed);
                }
                out.extend_from_slice(piece.value());
            }
            out
        }
        // Detached content (RFC 5652 §6.1) isn't a mail format.
        _ => return Err(DecryptError::Malformed),
    };
    if parts.len() > 3 {
        return Err(DecryptError::Malformed);
    }
    let cipher = cipher(&algorithm, authenticated)?;
    let (mac, aad) = if authenticated {
        let mut next = fields.next().ok_or(DecryptError::Malformed)?;
        let mut aad = Vec::new();
        if next.tag() == CONTEXT_1 {
            // RFC 5083 §2.1: the AAD is the DER of authAttrs with an EXPLICIT SET OF tag.
            aad = next.to_der().map_err(|_| DecryptError::Malformed)?;
            if let Some(tag) = aad.first_mut() {
                *tag = 0x31;
            }
            next = fields.next().ok_or(DecryptError::Malformed)?;
        }
        if next.tag() != Tag::OctetString || next.value().len() != GCM_TAG_LEN {
            return Err(DecryptError::Malformed);
        }
        (next.value().to_vec(), aad)
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(Envelope {
        recipients,
        cipher,
        ciphertext,
        mac,
        aad,
    })
}

fn cipher(
    algorithm: &AlgorithmIdentifierOwned,
    authenticated: bool,
) -> Result<Cipher, DecryptError> {
    let octets = |any: Option<&Any>| -> Result<Vec<u8>, DecryptError> {
        match any {
            Some(a) if a.tag() == Tag::OctetString => Ok(a.value().to_vec()),
            _ => Err(DecryptError::Malformed),
        }
    };
    match (algorithm.oid, authenticated) {
        (oid @ (AES128_CBC | AES192_CBC | AES256_CBC), false) => {
            let iv = octets(algorithm.parameters.as_ref())?;
            if iv.len() != AES_BLOCK {
                return Err(DecryptError::Malformed);
            }
            let key_len = match oid {
                AES128_CBC => 16,
                AES192_CBC => 24,
                _ => 32,
            };
            Ok(Cipher::Cbc { key_len, iv })
        }
        (oid @ (AES128_GCM | AES256_GCM), true) => {
            // GCMParameters ::= SEQUENCE { aes-nonce OCTET STRING, aes-ICVlen INTEGER DEFAULT 12 }
            let params = match algorithm.parameters.as_ref() {
                Some(p) if p.tag() == Tag::Sequence => members(p)?,
                _ => return Err(DecryptError::Malformed),
            };
            let nonce = octets(params.first())?;
            let icv_len = match params.get(1) {
                None => 12,
                Some(i) => i.decode_as::<u8>().map_err(|_| DecryptError::Malformed)?,
            };
            if params.len() > 2 || nonce.len() != GCM_NONCE_LEN {
                return Err(DecryptError::Malformed);
            }
            if usize::from(icv_len) != GCM_TAG_LEN {
                return Err(DecryptError::Unsupported);
            }
            let key_len = if oid == AES128_GCM { 16 } else { 32 };
            Ok(Cipher::Gcm { key_len, nonce })
        }
        // 3DES, RC2, AES-192-GCM, GCM inside plain enveloped-data, CBC inside
        // authEnveloped-data, anything else.
        _ => Err(DecryptError::Unsupported),
    }
}

/// The key-transport padding a keyEncryptionAlgorithm names.
fn key_transport(algorithm: &AlgorithmIdentifierOwned) -> Option<KeyTransport> {
    match algorithm.oid {
        RSA_ENCRYPTION => Some(KeyTransport::Pkcs1v15),
        RSAES_OAEP => {
            let Some(params) = algorithm.parameters.as_ref() else {
                return Some(KeyTransport::OaepSha1);
            };
            if params.tag() == Tag::Null {
                return Some(KeyTransport::OaepSha1);
            }
            let params = params.to_der().ok()?;
            let params = RsaOaepParams::from_der(&params).ok()?;
            let label_empty = params.p_source.oid == ID_P_SPECIFIED
                && params
                    .p_source
                    .parameters
                    .is_some_and(|p| p.tag() == Tag::OctetString && p.value().is_empty());
            let mgf = params.mask_gen.parameters.as_ref().map(|p| p.oid);
            if !label_empty || params.mask_gen.oid != ID_MGF1 {
                return None;
            }
            match (params.hash.oid, mgf) {
                (SHA1, Some(SHA1)) => Some(KeyTransport::OaepSha1),
                (SHA256, Some(SHA256)) => Some(KeyTransport::OaepSha256),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The outcome of the candidates tried so far, worst-informative first.
#[derive(Default)]
struct Tried {
    content_failure: Option<DecryptError>,
    keys_unavailable: bool,
    unsupported: bool,
    /// A RecipientInfo that couldn't be read: skipped, since it may be someone else's.
    malformed: bool,
}

fn unwrap_and_decrypt(
    envelope: &Envelope,
    own: &[OwnKey<'_>],
    ops: &dyn SmimeKeyOps,
) -> Result<Decrypted, DecryptError> {
    let mut tried = Tried::default();
    for raw in &envelope.recipients {
        let Some(info) = raw
            .to_der()
            .ok()
            .and_then(|der| RecipientInfo::from_der(&der).ok())
        else {
            tried.malformed = true;
            continue;
        };
        let ktri = match &info {
            RecipientInfo::Ktri(k) => k,
            RecipientInfo::Kari(k) => {
                // Key agreement (ECDH, RFC 5753) isn't decrypted in this release.
                for key in k.recipient_enc_keys.iter() {
                    let id = match &key.rid {
                        KeyAgreeRecipientIdentifier::IssuerAndSerialNumber(i) => {
                            match identifier_from_issuer_serial(&i.issuer, &i.serial_number) {
                                Ok(id) => id,
                                Err(_) => {
                                    tried.malformed = true;
                                    continue;
                                }
                            }
                        }
                        KeyAgreeRecipientIdentifier::RKeyId(r) => CmsIdentifier::SubjectKeyId(
                            r.subject_key_identifier.0.as_bytes().to_vec(),
                        ),
                    };
                    if own.iter().any(|o| identifies(&id, o.certificate)) {
                        tried.unsupported = true;
                    }
                }
                continue;
            }
            _ => continue,
        };
        let id = match &ktri.rid {
            RecipientIdentifier::IssuerAndSerialNumber(i) => {
                match identifier_from_issuer_serial(&i.issuer, &i.serial_number) {
                    Ok(id) => id,
                    Err(_) => {
                        tried.malformed = true;
                        continue;
                    }
                }
            }
            RecipientIdentifier::SubjectKeyIdentifier(ski) => {
                CmsIdentifier::SubjectKeyId(ski.0.as_bytes().to_vec())
            }
        };
        for key in own.iter().filter(|o| identifies(&id, o.certificate)) {
            if !ops.has_key(key.alias) {
                tried.keys_unavailable = true;
                continue;
            }
            let Some(padding) = key_transport(&ktri.key_enc_alg) else {
                tried.unsupported = true;
                continue;
            };
            let unwrapped = ops.decrypt_key_transport(key.alias, padding, ktri.enc_key.as_bytes());
            let (cek, forced) = match unwrapped {
                Ok(k) if k.len() == envelope.cipher.key_len() => (k, false),
                Ok(_) | Err(KeyOpsError::Failed { .. }) | Err(KeyOpsError::Unsupported) => {
                    (random_key(envelope.cipher.key_len()), true)
                }
                Err(KeyOpsError::AliasMissing) | Err(KeyOpsError::Invalidated) => {
                    tried.keys_unavailable = true;
                    continue;
                }
                Err(KeyOpsError::AuthenticationRequired) => {
                    return Err(DecryptError::AuthenticationRequired)
                }
            };
            // The content decryption runs in full either way.
            match decrypt_content(envelope, &cek) {
                Ok(content) if !forced => {
                    return Ok(Decrypted {
                        content,
                        authenticated: matches!(envelope.cipher, Cipher::Gcm { .. }),
                    })
                }
                Ok(_) | Err(_) => tried.content_failure = Some(envelope.cipher.failure()),
            }
        }
    }
    Err(if let Some(e) = tried.content_failure {
        e
    } else if tried.keys_unavailable {
        DecryptError::KeysUnavailable
    } else if tried.unsupported {
        DecryptError::Unsupported
    } else if tried.malformed {
        DecryptError::Malformed
    } else {
        DecryptError::NotARecipient
    })
}

/// A random content key, for the no-oracle rule. A failing random source leaves zeros, which
/// is still a key that fails: the result is `forced` either way.
fn random_key(len: usize) -> Zeroizing<Vec<u8>> {
    let mut key = Zeroizing::new(vec![0u8; len]);
    let _ = OsRng.try_fill_bytes(&mut key);
    key
}

fn decrypt_content(envelope: &Envelope, key: &[u8]) -> Result<Zeroizing<Vec<u8>>, ()> {
    let mut buffer = Zeroizing::new(envelope.ciphertext.clone());
    match &envelope.cipher {
        Cipher::Cbc { key_len, iv } => {
            if buffer.is_empty() || !buffer.len().is_multiple_of(AES_BLOCK) {
                return Err(());
            }
            let plain_len = match key_len {
                16 => cbc::Decryptor::<aes::Aes128>::new_from_slices(key, iv)
                    .map_err(|_| ())?
                    .decrypt_padded_mut::<Pkcs7>(&mut buffer)
                    .map(|p| p.len()),
                24 => cbc::Decryptor::<aes::Aes192>::new_from_slices(key, iv)
                    .map_err(|_| ())?
                    .decrypt_padded_mut::<Pkcs7>(&mut buffer)
                    .map(|p| p.len()),
                _ => cbc::Decryptor::<aes::Aes256>::new_from_slices(key, iv)
                    .map_err(|_| ())?
                    .decrypt_padded_mut::<Pkcs7>(&mut buffer)
                    .map(|p| p.len()),
            }
            .map_err(|_| ())?;
            buffer.truncate(plain_len);
            Ok(buffer)
        }
        Cipher::Gcm { key_len, nonce } => {
            let nonce = Nonce::from_slice(nonce);
            let tag = GcmTag::from_slice(&envelope.mac);
            let result = if *key_len == 16 {
                Aes128Gcm::new_from_slice(key)
                    .map_err(|_| ())?
                    .decrypt_in_place_detached(nonce, &envelope.aad, &mut buffer, tag)
            } else {
                Aes256Gcm::new_from_slice(key)
                    .map_err(|_| ())?
                    .decrypt_in_place_detached(nonce, &envelope.aad, &mut buffer, tag)
            };
            // On failure the buffer may hold unauthenticated plaintext: it is zeroised on drop.
            result.map_err(|_| ())?;
            Ok(buffer)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_ops::TestKeyOps;

    #[test]
    fn garbage_is_refused_without_panicking() {
        let ops = TestKeyOps::new();
        assert_eq!(decrypt(&[], &[], &ops).err(), Some(DecryptError::Malformed));
        assert_eq!(
            decrypt(&vec![0; MAX_CMS_BYTES + 1], &[], &ops).err(),
            Some(DecryptError::OverLimit)
        );
    }

    #[test]
    fn a_random_key_has_the_length_asked_for() {
        assert_eq!(random_key(16).len(), 16);
        assert_eq!(random_key(32).len(), 32);
    }

    #[test]
    fn cbc_refuses_a_ciphertext_that_is_not_whole_blocks() {
        let envelope = Envelope {
            recipients: Vec::new(),
            cipher: Cipher::Cbc {
                key_len: 16,
                iv: vec![0; 16],
            },
            ciphertext: vec![0; 15],
            mac: Vec::new(),
            aad: Vec::new(),
        };
        assert!(decrypt_content(&envelope, &[0; 16]).is_err());
    }
}
