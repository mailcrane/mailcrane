//! Writing OpenPGP messages for PGP/MIME (#527, RFC 3156, ADR 0010): a
//! detached signature over a MIME entity, and one encrypted message (signed
//! inside when asked, RFC 3156 §6.2) to a set of public keys.
//!
//! Encryption is always SEIPD v1 with MDC (RFC 9580 §5.13.1) and AES-256,
//! never the old unprotected SED packet. Signatures use SHA-256, so the
//! `micalg` is always [`MICALG`]. The plaintext passed in is the caller's;
//! nothing here writes it anywhere or puts it in an error.

use std::io::Cursor;

use pgp::composed::{ArmorOptions, Deserializable, MessageBuilder, SignedPublicKey};
use pgp::crypto::hash::HashAlgorithm;
use pgp::crypto::sym::SymmetricKeyAlgorithm;
use pgp::packet::{KeyFlags, Signature, SignatureType};
use pgp::types::{KeyDetails, Password, SigningKey, Tag};

use crate::info::{allows, created, hex_upper, key_flags, Use};
use crate::{parse_secret, KeyInfo, SecretKeyMaterial, MAX_MESSAGE_BYTES};

/// The `micalg` parameter for what [`sign_detached`] writes (RFC 3156 §5).
pub const MICALG: &str = "pgp-sha256";

/// The largest entity [`encrypt`] takes. Its armored ciphertext (about 1.36
/// times as large, plus the session key packets) then stays under
/// [`MAX_MESSAGE_BYTES`], so the reader (#526) can open what was written,
/// the sender's own Sent copy included.
pub const MAX_ENCRYPT_BYTES: usize = 23 * 1024 * 1024;

/// The largest entity [`sign_detached`] takes: what the reader checks.
pub const MAX_SIGN_BYTES: usize = MAX_MESSAGE_BYTES;

/// The most distinct keys one message is encrypted to.
pub const MAX_RECIPIENT_KEYS: usize = 501;

/// Why a message couldn't be signed or encrypted.
///
/// No variant carries message text, key material or rPGP's own error text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ComposeError {
    /// The entity is larger than the limit for this operation.
    #[error("the message is larger than {max} bytes")]
    TooLarge {
        /// The limit.
        max: usize,
    },
    /// No recipient key was given, or more than [`MAX_RECIPIENT_KEYS`].
    #[error("between 1 and {max} recipient keys are needed")]
    RecipientCount {
        /// The limit.
        max: usize,
    },
    /// A recipient key doesn't parse.
    #[error("a recipient key is malformed")]
    MalformedKey,
    /// A recipient key has no usable encryption key: it's revoked, expired,
    /// or none of its keys may encrypt.
    #[error("the key {fingerprint} can't be encrypted to")]
    CannotEncryptTo {
        /// Its primary key fingerprint, upper-case hex.
        fingerprint: String,
    },
    /// The signing key is revoked.
    #[error("the signing key is revoked")]
    SigningKeyRevoked,
    /// The signing key has expired.
    #[error("the signing key has expired")]
    SigningKeyExpired,
    /// Neither the signing key's primary key nor any of its secret subkeys
    /// may sign.
    #[error("the key has no part that may sign")]
    CannotSign,
    /// Something this version doesn't support (a v6 recipient key, say).
    #[error("not supported: {what}")]
    Unsupported {
        /// What isn't supported, in a few words.
        what: &'static str,
    },
    /// Signing, encrypting or serialising failed.
    #[error("the OpenPGP operation failed")]
    Operation,
}

/// A detached signature over `entity` (the signed MIME entity, headers
/// included, CRLF line ends, exactly as it goes into the first part of a
/// `multipart/signed`; RFC 3156 §5), ASCII-armored, made with SHA-256 by the
/// key's signing part. Write it with `micalg=`[`MICALG`].
///
/// It's a binary-mode signature (type 0x00) over the bytes as given: the
/// caller passes the canonical CRLF form, which is what RFC 3156 §5 signs.
pub fn sign_detached(entity: &[u8], signer: &SecretKeyMaterial) -> Result<String, ComposeError> {
    if entity.len() > MAX_SIGN_BYTES {
        return Err(ComposeError::TooLarge {
            max: MAX_SIGN_BYTES,
        });
    }
    let key = parse_secret(signer.expose()).map_err(|_| ComposeError::Operation)?;
    let part = signing_part(&key)?;
    let sig = match part {
        SigningPart::Primary => pgp::composed::DetachedSignature::sign_binary_data(
            rand::rngs::OsRng,
            &key.primary_key,
            &Password::empty(),
            HashAlgorithm::Sha256,
            entity,
        ),
        SigningPart::Subkey(i) => {
            let sub = key.secret_subkeys.get(i).ok_or(ComposeError::CannotSign)?;
            pgp::composed::DetachedSignature::sign_binary_data(
                rand::rngs::OsRng,
                &sub.key,
                &Password::empty(),
                HashAlgorithm::Sha256,
                entity,
            )
        }
    }
    .map_err(|_| ComposeError::Operation)?;
    sig.to_armored_string(ArmorOptions::default())
        .map_err(|_| ComposeError::Operation)
}

/// One OpenPGP message holding `entity` (the inner MIME entity, RFC 3156 §4),
/// encrypted to every key in `recipients` (binary transferable public keys),
/// each distinct key once, and signed inside by `signer` when given (one
/// combined signed and encrypted message, RFC 3156 §6.2). ASCII-armored, for
/// the `application/octet-stream` part of a `multipart/encrypted`.
///
/// Each key is encrypted to through its newest valid encryption subkey (or
/// its primary key when that's the only one that may encrypt). A revoked or
/// expired key, or one with nothing that may encrypt, is refused with
/// [`ComposeError::CannotEncryptTo`]: nothing is written for anyone.
pub fn encrypt(
    entity: &[u8],
    recipients: &[&[u8]],
    signer: Option<&SecretKeyMaterial>,
) -> Result<String, ComposeError> {
    if entity.len() > MAX_ENCRYPT_BYTES {
        return Err(ComposeError::TooLarge {
            max: MAX_ENCRYPT_BYTES,
        });
    }
    if recipients.is_empty() || recipients.len() > MAX_RECIPIENT_KEYS {
        return Err(ComposeError::RecipientCount {
            max: MAX_RECIPIENT_KEYS,
        });
    }
    let now = unix_now();
    let mut keys: Vec<SignedPublicKey> = Vec::new();
    for bytes in recipients {
        let key = SignedPublicKey::from_bytes(Cursor::new(*bytes))
            .map_err(|_| ComposeError::MalformedKey)?;
        if !keys
            .iter()
            .any(|k| k.primary_key.fingerprint() == key.primary_key.fingerprint())
        {
            keys.push(key);
        }
    }
    let mut targets = Vec::with_capacity(keys.len());
    for key in &keys {
        targets.push(encryption_target(key, now)?);
    }

    let secret = signer
        .map(|s| parse_secret(s.expose()).map_err(|_| ComposeError::Operation))
        .transpose()?;
    let signing = secret.as_ref().map(signing_part).transpose()?;

    let mut builder = MessageBuilder::from_bytes("", entity.to_vec())
        .seipd_v1(rand::rngs::OsRng, SymmetricKeyAlgorithm::AES256);
    for target in &targets {
        let result = match target {
            Target::Primary(key) => builder.encrypt_to_key(rand::rngs::OsRng, &key.primary_key),
            Target::Subkey(key, i) => match key.public_subkeys.get(*i) {
                Some(sub) => builder.encrypt_to_key(rand::rngs::OsRng, &sub.key),
                None => return Err(ComposeError::Operation),
            },
        };
        result.map_err(encrypt_error)?;
    }
    if let (Some(key), Some(part)) = (secret.as_ref(), signing) {
        let signing_key: &dyn SigningKey = match part {
            SigningPart::Primary => &key.primary_key,
            SigningPart::Subkey(i) => {
                &key.secret_subkeys
                    .get(i)
                    .ok_or(ComposeError::CannotSign)?
                    .key
            }
        };
        builder.sign(signing_key, Password::empty(), HashAlgorithm::Sha256);
    }
    builder
        .to_armored_string(rand::rngs::OsRng, ArmorOptions::default())
        .map_err(|_| ComposeError::Operation)
}

/// The key ids an encrypted message (armored or binary) names in its
/// public-key session key packets (RFC 9580 §5.1), upper-case hex, in order:
/// what anyone who receives it can read without a key. A wildcard id is
/// listed as sixteen zeros.
pub fn recipient_key_ids(message: &[u8]) -> Result<Vec<String>, crate::MessageError> {
    use pgp::composed::{Esk, Message};
    if message.len() > MAX_MESSAGE_BYTES {
        return Err(crate::MessageError::TooLarge {
            max: MAX_MESSAGE_BYTES,
        });
    }
    let armored = crate::skip_to_armor(message);
    let msg = if armored.starts_with(b"-----BEGIN PGP MESSAGE-----") {
        Message::from_armor(Cursor::new(armored))
            .map(|(m, _)| m)
            .map_err(|_| crate::MessageError::Malformed)?
    } else {
        Message::from_bytes(Cursor::new(message)).map_err(|_| crate::MessageError::Malformed)?
    };
    let Message::Encrypted { esk, .. } = msg else {
        return Err(crate::MessageError::NotEncrypted);
    };
    Ok(esk
        .iter()
        .filter_map(|e| match e {
            // An id that can't be read (v6, or anonymous) counts as the
            // wildcard, so every session key packet is listed.
            Esk::PublicKeyEncryptedSessionKey(p) => Some(
                p.id()
                    .map(|id| hex_upper(id.as_ref()))
                    .unwrap_or_else(|_| "0".repeat(16)),
            ),
            Esk::SymKeyEncryptedSessionKey(_) => None,
        })
        .collect())
}

/// The newest subkey binding signature among `signatures` that `verifies`,
/// or `None` when none does or any verified one is a revocation: a subkey its
/// owner revoked stays revoked whatever binding comes later or in the same
/// second (RFC 9580 §5.2.1.11), so a merged or supplied update can't bring
/// it back.
fn live_binding(
    signatures: &[Signature],
    verifies: impl Fn(&Signature) -> bool,
) -> Option<&Signature> {
    let valid: Vec<&Signature> = signatures.iter().filter(|sig| verifies(sig)).collect();
    if valid
        .iter()
        .any(|sig| sig.typ() == Some(SignatureType::SubkeyRevocation))
    {
        return None;
    }
    valid
        .into_iter()
        .filter(|sig| sig.typ() == Some(SignatureType::SubkeyBinding))
        .max_by_key(|sig| created(sig))
}

/// Which of a public key's parts a message is encrypted to.
enum Target<'k> {
    Primary(&'k SignedPublicKey),
    Subkey(&'k SignedPublicKey, usize),
}

/// The part of `key` to encrypt to at `now`: the newest bound, unrevoked,
/// unexpired subkey that may encrypt, else the primary key if it may.
fn encryption_target(key: &SignedPublicKey, now: i64) -> Result<Target<'_>, ComposeError> {
    let fingerprint = || hex_upper(key.primary_key.fingerprint().as_bytes());
    if u8::from(key.primary_key.version()) != 4 {
        // SEIPD v1 goes with v4 keys (ADR 0010); v6 keys need SEIPD v2.
        return Err(ComposeError::Unsupported {
            what: "encrypting to a key other than OpenPGP v4",
        });
    }
    let info = KeyInfo::from_public_at(key, now).map_err(|_| ComposeError::MalformedKey)?;
    let expired = info.expires_at.is_some_and(|at| at <= now);
    if info.revoked || expired || !info.can_encrypt {
        return Err(ComposeError::CannotEncryptTo {
            fingerprint: fingerprint(),
        });
    }
    let primary = &key.primary_key;
    let best = key
        .public_subkeys
        .iter()
        .enumerate()
        .filter_map(|(i, sub)| {
            let binding = live_binding(&sub.signatures, |sig| {
                sig.verify_subkey_binding(primary, &sub.key).is_ok()
            })?;
            let sub_created = i64::from(sub.key.created_at().as_secs());
            let expired = binding
                .key_expiration_time()
                .map(|d| d.as_secs())
                .filter(|secs| *secs > 0)
                .is_some_and(|secs| sub_created.saturating_add(i64::from(secs)) <= now);
            let may = !expired
                && allows(key_flags(binding).as_ref(), Use::Encrypt)
                && sub.key.algorithm().can_encrypt();
            may.then_some((i, sub_created))
        })
        .max_by_key(|(_, created)| *created);
    if let Some((i, _)) = best {
        return Ok(Target::Subkey(key, i));
    }
    if allows(primary_flags(key).as_ref(), Use::Encrypt) && primary.algorithm().can_encrypt() {
        return Ok(Target::Primary(key));
    }
    Err(ComposeError::CannotEncryptTo {
        fingerprint: fingerprint(),
    })
}

/// Which part of a secret key signs.
#[derive(Clone, Copy)]
enum SigningPart {
    Primary,
    Subkey(usize),
}

/// The part of the user's own key that signs: refused when the key is
/// revoked or expired; else the primary key if it may sign, else the newest
/// bound, back-signed, unrevoked, unexpired secret subkey that may.
fn signing_part(key: &pgp::composed::SignedSecretKey) -> Result<SigningPart, ComposeError> {
    let public = key.to_public_key();
    let now = unix_now();
    let info = KeyInfo::from_public_at(&public, now).map_err(|_| ComposeError::Operation)?;
    if info.revoked {
        return Err(ComposeError::SigningKeyRevoked);
    }
    if info.expires_at.is_some_and(|at| at <= now) {
        return Err(ComposeError::SigningKeyExpired);
    }
    let primary = &public.primary_key;
    if allows(primary_flags(&public).as_ref(), Use::Sign) && primary.algorithm().can_sign() {
        return Ok(SigningPart::Primary);
    }
    let best = key
        .secret_subkeys
        .iter()
        .enumerate()
        .filter_map(|(i, sub)| {
            let sub_public = sub.key.public_key();
            let binding = live_binding(&sub.signatures, |sig| {
                sig.verify_subkey_binding(primary, sub_public).is_ok()
            })?;
            let sub_created = i64::from(sub_public.created_at().as_secs());
            let expired = binding
                .key_expiration_time()
                .map(|d| d.as_secs())
                .filter(|secs| *secs > 0)
                .is_some_and(|secs| sub_created.saturating_add(i64::from(secs)) <= now);
            let back_signed = binding
                .embedded_signature()
                .is_some_and(|back| back.verify_primary_key_binding(sub_public, primary).is_ok());
            let may = !expired
                && back_signed
                && allows(key_flags(binding).as_ref(), Use::Sign)
                && sub_public.algorithm().can_sign();
            may.then_some((i, sub_created))
        })
        .max_by_key(|(_, created)| *created);
    best.map(|(i, _)| SigningPart::Subkey(i))
        .ok_or(ComposeError::CannotSign)
}

/// The primary key's own flags: from its newest valid direct-key signature,
/// else from the newest valid user id certification (the primary-flagged
/// one first), as [`KeyInfo`] reads them.
fn primary_flags(key: &SignedPublicKey) -> Option<KeyFlags> {
    let primary = &key.primary_key;
    let direct = key
        .details
        .direct_signatures
        .iter()
        .filter(|sig| sig.typ() == Some(SignatureType::Key) && sig.verify_key(primary).is_ok())
        .max_by_key(|sig| created(sig));
    if let Some(flags) = direct.and_then(key_flags) {
        return Some(flags);
    }
    let cert: Option<&Signature> = key
        .details
        .users
        .iter()
        .filter_map(|user| {
            user.signatures
                .iter()
                .filter(|sig| {
                    sig.verify_certification(primary, Tag::UserId, &user.id)
                        .is_ok()
                })
                .max_by_key(|sig| created(sig))
        })
        .filter(|sig| sig.typ() != Some(SignatureType::CertRevocation))
        .max_by_key(|sig| (sig.is_primary(), created(sig)));
    cert.and_then(key_flags)
}

fn encrypt_error(e: pgp::errors::Error) -> ComposeError {
    match e {
        pgp::errors::Error::Unsupported { .. } => ComposeError::Unsupported {
            what: "this recipient key's algorithm",
        },
        _ => ComposeError::Operation,
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}
