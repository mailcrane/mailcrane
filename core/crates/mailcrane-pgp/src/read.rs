//! Reading OpenPGP messages: decrypt, and check signatures (#526, ADR 0010).
//!
//! Every input is hostile (AGENTS.md §3). Sizes are checked before parsing,
//! the plaintext is read through a limit (a small compressed packet can hold
//! gigabytes of zeros), and at most [`MAX_COMPRESSION_LAYERS`] compressed
//! layers are opened. Decrypted text lives only in [`Decrypted`], zeroed when
//! dropped; nothing here writes it anywhere or puts it in an error.

use std::fmt;
use std::io::{Cursor, Read};

use pgp::composed::{
    CleartextSignedMessage, Deserializable, DetachedSignature, Message, SignedPublicKey,
    SignedSecretKey,
};
use pgp::packet::{PublicKey, PublicSubkey, Signature};
use pgp::types::{KeyDetails, Password, VerifyingKey};
use zeroize::Zeroizing;

use crate::info::hex_upper;
use crate::{KeyInfo, SecretKeyMaterial};

/// The largest message (armored or binary) accepted, checked before parsing.
pub const MAX_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

/// The largest plaintext a message may decrypt or decompress to.
pub const MAX_PLAINTEXT_BYTES: usize = 32 * 1024 * 1024;

/// The most compressed layers opened inside one message (RFC 9580 §5.6). One
/// is what every implementation writes; a second is allowed for a compressed
/// message signed and compressed again.
pub const MAX_COMPRESSION_LAYERS: usize = 2;

/// The most public keys a signature is checked against in one call.
pub const MAX_VERIFIERS: usize = 100;

/// Why a message couldn't be read.
///
/// No variant carries message text, key material or rPGP's own error text
/// (which can quote packet contents).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MessageError {
    /// The message is larger than [`MAX_MESSAGE_BYTES`].
    #[error("the message is larger than {max} bytes")]
    TooLarge {
        /// The limit.
        max: usize,
    },
    /// The plaintext is larger than [`MAX_PLAINTEXT_BYTES`].
    #[error("the message's plaintext is larger than {max} bytes")]
    PlaintextTooLarge {
        /// The limit.
        max: usize,
    },
    /// More than [`MAX_COMPRESSION_LAYERS`] compressed layers.
    #[error("the message nests too many compressed layers")]
    TooDeep,
    /// More than [`MAX_VERIFIERS`] public keys were given.
    #[error("more than {max} keys to check signatures against")]
    TooManyKeys {
        /// The limit.
        max: usize,
    },
    /// The message data is malformed.
    #[error("the message data is malformed")]
    Malformed,
    /// The message isn't encrypted.
    #[error("the message isn't encrypted")]
    NotEncrypted,
    /// None of the given secret keys can decrypt it.
    #[error("none of your keys can decrypt this message")]
    NoKey,
    /// The encrypted data was changed in transit, or decryption failed
    /// part-way (the integrity check, MDC or AEAD, didn't hold).
    #[error("the encrypted data is damaged or was changed")]
    Integrity,
    /// Something this version doesn't support (such as BZip2 compression).
    #[error("not supported: {what}")]
    Unsupported {
        /// What isn't supported, in a few words.
        what: &'static str,
    },
}

/// What a signature says, checked against the public keys given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureStatus {
    /// It verifies, by a key that was valid when it was made.
    Valid {
        /// The signer's primary key fingerprint, upper-case hex.
        fingerprint: String,
    },
    /// It verifies, but the key had expired when the signature was made.
    ExpiredKey {
        /// The signer's primary key fingerprint.
        fingerprint: String,
    },
    /// It verifies, but the key is revoked.
    RevokedKey {
        /// The signer's primary key fingerprint.
        fingerprint: String,
    },
    /// The key is known, and the signature doesn't verify: the content or
    /// the signature was changed.
    Bad {
        /// The claimed signer's primary key fingerprint.
        fingerprint: String,
    },
    /// None of the given keys made it.
    UnknownKey {
        /// The issuer it names, upper-case hex: a fingerprint when the
        /// signature has one, else a 64-bit key id; `None` if it names neither.
        issuer: Option<String>,
    },
}

/// A decrypted message. The plaintext is zeroed when this is dropped, and
/// `Debug` never prints it.
pub struct Decrypted {
    plaintext: Zeroizing<Vec<u8>>,
    decrypted_with: String,
    signatures: Vec<SignatureStatus>,
}

impl Decrypted {
    /// The literal data: for PGP/MIME, the inner MIME entity (RFC 3156 §4).
    /// Use it in memory; don't store it (ADR 0010's plaintext rules).
    pub fn plaintext(&self) -> &[u8] {
        &self.plaintext
    }

    /// The primary key fingerprint of the secret key that decrypted it.
    pub fn decrypted_with(&self) -> &str {
        &self.decrypted_with
    }

    /// The signatures inside the encryption (signed, then encrypted), each
    /// checked. Empty when it wasn't signed inside.
    pub fn signatures(&self) -> &[SignatureStatus] {
        &self.signatures
    }
}

impl fmt::Debug for Decrypted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decrypted")
            .field("plaintext_len", &self.plaintext.len())
            .field("decrypted_with", &self.decrypted_with)
            .field("signatures", &self.signatures)
            .finish()
    }
}

/// A cleartext-signed text (inline PGP, RFC 9580 §7), with its signatures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleartextVerified {
    /// The text as signed, dash-escaping removed. It's data (AGENTS.md §4).
    pub text: String,
    /// Each signature, checked.
    pub signatures: Vec<SignatureStatus>,
}

/// Decrypts `message` (armored or binary) with whichever of `secret_keys`
/// it was encrypted to, and checks any signature inside it against
/// `verifiers` (binary transferable public keys).
///
/// Only integrity-protected encryption is read (SEIPD v1 with MDC, or v2):
/// the old malleable kind is refused as [`MessageError::Integrity`].
pub fn decrypt(
    message: &[u8],
    secret_keys: &[&SecretKeyMaterial],
    verifiers: &[&[u8]],
) -> Result<Decrypted, MessageError> {
    check_size(message)?;
    let verifiers = parse_verifiers(verifiers)?;
    if !parse_message(message)?.is_encrypted() {
        return Err(MessageError::NotEncrypted);
    }
    for material in secret_keys {
        let key = SignedSecretKey::from_bytes(Cursor::new(material.expose()))
            .map_err(|_| MessageError::Malformed)?;
        // The message reader is consumed by an attempt, so each key parses it again.
        let msg = match parse_message(message)?.decrypt(&Password::empty(), &key) {
            Ok(msg) => msg,
            Err(pgp::errors::Error::MissingKey) => continue,
            Err(e) => return Err(decrypt_error(e)),
        };
        let (plaintext, signatures) = read_plaintext(msg, &verifiers)?;
        return Ok(Decrypted {
            plaintext,
            decrypted_with: material.info().fingerprint.clone(),
            signatures,
        });
    }
    Err(MessageError::NoKey)
}

/// Checks a detached signature (armored or binary; RFC 3156 §5 puts one in
/// the second part of multipart/signed) over `data`, the signed bytes exactly
/// as they came, against `verifiers` (binary transferable public keys).
pub fn verify_detached_signature(
    data: &[u8],
    signature: &[u8],
    verifiers: &[&[u8]],
) -> Result<Vec<SignatureStatus>, MessageError> {
    check_size(data)?;
    check_size(signature)?;
    let verifiers = parse_verifiers(verifiers)?;
    let signature = crate::skip_to_armor(signature);
    let sigs = match DetachedSignature::from_armor_many(Cursor::new(signature)) {
        Ok((iter, _)) => iter.collect::<Result<Vec<_>, _>>(),
        Err(_) => DetachedSignature::from_bytes_many(Cursor::new(signature))
            .map_err(|_| MessageError::Malformed)?
            .collect::<Result<Vec<_>, _>>(),
    }
    .map_err(|_| MessageError::Malformed)?;
    if sigs.is_empty() {
        return Err(MessageError::Malformed);
    }
    Ok(sigs
        .iter()
        .map(|sig| {
            judge(&sig.signature, &verifiers, |signer| match signer {
                Signer::Primary(k) => sig.verify(k, data).is_ok(),
                Signer::Subkey(k) => sig.verify(k, data).is_ok(),
            })
        })
        .collect())
}

/// Checks a cleartext-signed text (`-----BEGIN PGP SIGNED MESSAGE-----`, as
/// inline PGP puts in a text/plain body) against `verifiers`.
pub fn verify_cleartext(
    armored: &[u8],
    verifiers: &[&[u8]],
) -> Result<CleartextVerified, MessageError> {
    check_size(armored)?;
    let verifiers = parse_verifiers(verifiers)?;
    let input = crate::skip_to_armor(armored);
    let (msg, _) = CleartextSignedMessage::from_armor(Cursor::new(input))
        .map_err(|_| MessageError::Malformed)?;
    let signatures = msg
        .signatures()
        .iter()
        .map(|sig| {
            let text = msg.signed_text();
            judge(sig, &verifiers, |signer| match signer {
                Signer::Primary(k) => sig.verify(k, text.as_bytes()).is_ok(),
                Signer::Subkey(k) => sig.verify(k, text.as_bytes()).is_ok(),
            })
        })
        .collect();
    Ok(CleartextVerified {
        text: msg.text().to_owned(),
        signatures,
    })
}

fn check_size(input: &[u8]) -> Result<(), MessageError> {
    if input.len() > MAX_MESSAGE_BYTES {
        return Err(MessageError::TooLarge {
            max: MAX_MESSAGE_BYTES,
        });
    }
    Ok(())
}

fn parse_verifiers(verifiers: &[&[u8]]) -> Result<Vec<SignedPublicKey>, MessageError> {
    if verifiers.len() > MAX_VERIFIERS {
        return Err(MessageError::TooManyKeys { max: MAX_VERIFIERS });
    }
    verifiers
        .iter()
        .map(|k| SignedPublicKey::from_bytes(Cursor::new(*k)).map_err(|_| MessageError::Malformed))
        .collect()
}

/// Armored or binary, whichever it is.
fn parse_message(input: &[u8]) -> Result<Message<'_>, MessageError> {
    let armored = crate::skip_to_armor(input);
    if armored.starts_with(b"-----BEGIN PGP MESSAGE-----") {
        Message::from_armor(Cursor::new(armored))
            .map(|(m, _)| m)
            .map_err(|_| MessageError::Malformed)
    } else {
        Message::from_bytes(Cursor::new(input)).map_err(|_| MessageError::Malformed)
    }
}

/// Opens compressed layers, reads the literal data through the limit, then
/// checks the signatures (which needs the whole message read).
fn read_plaintext(
    mut msg: Message<'_>,
    verifiers: &[SignedPublicKey],
) -> Result<(Zeroizing<Vec<u8>>, Vec<SignatureStatus>), MessageError> {
    let mut layers = 0;
    while msg.is_compressed() || is_signed_compressed(&msg) {
        if layers == MAX_COMPRESSION_LAYERS {
            return Err(MessageError::TooDeep);
        }
        layers += 1;
        msg = msg.decompress().map_err(decompress_error)?;
    }
    if msg.is_encrypted() {
        // Encrypted again inside: nothing writes that, so don't open it.
        return Err(MessageError::Unsupported {
            what: "a message encrypted twice",
        });
    }
    let mut plaintext = Zeroizing::new(Vec::new());
    let limit = u64::try_from(MAX_PLAINTEXT_BYTES).unwrap_or(u64::MAX);
    (&mut msg)
        .take(limit.saturating_add(1))
        .read_to_end(&mut plaintext)
        .map_err(read_error)?;
    if plaintext.len() > MAX_PLAINTEXT_BYTES {
        return Err(MessageError::PlaintextTooLarge {
            max: MAX_PLAINTEXT_BYTES,
        });
    }
    let signatures = match &msg {
        Message::Signed { reader, .. } => (0..reader.num_signatures())
            .filter_map(|i| reader.signature(i).map(|sig| (i, sig)))
            .map(|(i, sig)| {
                judge(sig, verifiers, |signer| {
                    msg.verify_nested_explicit(i, signer.as_dyn()).is_ok()
                })
            })
            .collect(),
        _ => Vec::new(),
    };
    Ok((plaintext, signatures))
}

/// A signed message whose signed data is compressed: rPGP opens that through
/// `decompress` on the signed message.
fn is_signed_compressed(msg: &Message<'_>) -> bool {
    match msg {
        Message::Signed { reader, .. } => reader.get_ref().is_compressed(),
        _ => false,
    }
}

/// The key a signature is checked with: rPGP's checks take a sized key type.
#[derive(Clone, Copy)]
enum Signer<'k> {
    Primary(&'k PublicKey),
    Subkey(&'k PublicSubkey),
}

impl<'k> Signer<'k> {
    fn as_dyn(self) -> &'k dyn VerifyingKey {
        match self {
            Signer::Primary(k) => k,
            Signer::Subkey(k) => k,
        }
    }
}

/// Finds the key a signature names among `verifiers` and checks it with
/// `verifies`; a subkey counts only with a valid binding to its primary key.
fn judge(
    sig: &Signature,
    verifiers: &[SignedPublicKey],
    verifies: impl Fn(Signer<'_>) -> bool,
) -> SignatureStatus {
    let fingerprints: Vec<Vec<u8>> = sig
        .issuer_fingerprint()
        .iter()
        .map(|f| f.as_bytes().to_vec())
        .collect();
    let key_ids: Vec<Vec<u8>> = sig
        .issuer_key_id()
        .iter()
        .map(|k| k.as_ref().to_vec())
        .collect();
    let names = |fpr: &[u8], id: &[u8]| {
        fingerprints.iter().any(|f| f == fpr) || key_ids.iter().any(|k| k == id)
    };
    for key in verifiers {
        let primary = &key.primary_key;
        let signer = if names(
            primary.fingerprint().as_bytes(),
            primary.legacy_key_id().as_ref(),
        ) {
            Some(Signer::Primary(primary))
        } else {
            key.public_subkeys
                .iter()
                .find(|sub| {
                    names(
                        sub.key.fingerprint().as_bytes(),
                        sub.key.legacy_key_id().as_ref(),
                    ) && sub.verify_bindings(primary).is_ok()
                })
                .map(|sub| Signer::Subkey(&sub.key))
        };
        let Some(signer) = signer else { continue };
        let fingerprint = hex_upper(primary.fingerprint().as_bytes());
        if !verifies(signer) {
            return SignatureStatus::Bad { fingerprint };
        }
        let Ok(info) = KeyInfo::from_public(key) else {
            return SignatureStatus::Bad { fingerprint };
        };
        let made = sig.created().map(|t| i64::from(t.as_secs()));
        return if info.revoked {
            SignatureStatus::RevokedKey { fingerprint }
        } else if matches!((info.expires_at, made), (Some(exp), Some(made)) if made >= exp) {
            SignatureStatus::ExpiredKey { fingerprint }
        } else {
            SignatureStatus::Valid { fingerprint }
        };
    }
    let issuer = fingerprints
        .first()
        .or(key_ids.first())
        .map(|b| hex_upper(b));
    SignatureStatus::UnknownKey { issuer }
}

fn decrypt_error(e: pgp::errors::Error) -> MessageError {
    match e {
        pgp::errors::Error::Unsupported { .. } => MessageError::Unsupported {
            what: "this message's encryption",
        },
        _ => MessageError::Integrity,
    }
}

/// rPGP has no accessor for the algorithm; an algorithm it wasn't built with
/// (BZip2 here, ADR 0010) comes back as an `InvalidInput` I/O error.
fn decompress_error(e: pgp::errors::Error) -> MessageError {
    match e {
        pgp::errors::Error::Unsupported { .. } => MessageError::Unsupported {
            what: "this message's compression",
        },
        pgp::errors::Error::IO { source, .. }
            if source.kind() == std::io::ErrorKind::InvalidInput =>
        {
            MessageError::Unsupported {
                what: "this message's compression",
            }
        }
        _ => MessageError::Malformed,
    }
}

/// Reading the plaintext is where the integrity check (MDC or AEAD) fails,
/// and where an unsupported compression algorithm first shows.
fn read_error(e: std::io::Error) -> MessageError {
    let unsupported = e
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<pgp::errors::Error>())
        .is_some_and(|inner| matches!(inner, pgp::errors::Error::Unsupported { .. }));
    if unsupported {
        MessageError::Unsupported {
            what: "this message's compression",
        }
    } else {
        MessageError::Integrity
    }
}
