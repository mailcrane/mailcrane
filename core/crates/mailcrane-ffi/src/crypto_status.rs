//! What an OpenPGP-protected message's protection says, for the reader (#526).
//!
//! Plain FFI copies of `mailcrane_core::pgp::CryptoStatus`: codes only, never library text. The
//! app shows them behind the crypto flag (#529).
//!
//! Signatures are checked against every key in `pgp_keys`. Nothing is decrypted here yet: the
//! FFI has no way to unwrap the user's secret keys until the platform key wrap is installed
//! (#1425), so an encrypted message reports why it can't be opened, and its body stays as it is.
//! The body isn't split by coverage yet either (#526): see [`CryptoCoverage::Partial`].

use mailcrane_core::pgp;
use mailcrane_mime::protected::{self, Protection};
use mailcrane_store::Store;

/// The status of the stored message `raw` sent by `from`, or `None` if it has no OpenPGP
/// protection or the status couldn't be worked out: it's extra, so the message opens either way.
/// Plain mail never reads `pgp_keys`. Nothing is decrypted, and the opened content is dropped
/// (zeroised) here.
pub(crate) fn crypto_status_for(store: &Store, raw: &[u8], from: &str) -> Option<CryptoStatus> {
    if matches!(
        protected::protection(raw),
        Ok(Protection::None) | Err(protected::ProtectionError::Mime(_))
    ) {
        return None;
    }
    let rows = match store.pgp_keys() {
        Ok(rows) => rows,
        Err(e) => {
            // Error codes only (AGENTS.md §4.4).
            tracing::warn!(error = %e, "keys unreadable: no crypto status");
            return None;
        }
    };
    let keys: Vec<pgp::PublicKey<'_>> = rows
        .iter()
        .map(|row| pgp::PublicKey {
            key: &row.public_key,
            // Every key in `pgp_keys` was imported or made by the user (ADR 0010).
            on_file: true,
        })
        .collect();
    let has_secret = rows.iter().any(|row| row.wrapped.is_some());
    // Asked for only when the message is encrypted. No secret key: "not for you". With one, it
    // can't be unwrapped here yet (#1425): `Unsupported`, not `KeysUnavailable`, which says the
    // keys are lost.
    let mut secrets = || pgp::Secrets {
        keys: Vec::new(),
        missing: has_secret.then_some(pgp::CannotDecrypt::Unsupported),
    };
    pgp::open_protected(raw, from, &keys, &mut secrets).map(|opened| opened.status.into())
}

/// The status of a protected message.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CryptoStatus {
    /// Whether it was encrypted, and whether it opened.
    pub encryption: CryptoEncryption,
    /// What its signature says.
    pub signature: CryptoSignature,
    /// How much of what's shown the protection covers.
    pub coverage: CryptoCoverage,
}

/// Whether the message was encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CryptoEncryption {
    /// It wasn't.
    None,
    /// It was, and it's decrypted.
    Decrypted,
    /// It was, and it couldn't be decrypted: only the outer headers are shown.
    CannotDecrypt {
        /// Why.
        reason: CannotDecryptReason,
    },
}

/// Why an encrypted message couldn't be decrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CannotDecryptReason {
    /// None of the user's keys can: it was encrypted to others.
    NoSecretKey,
    /// The user's secret keys can't be unlocked on this device.
    KeysUnavailable,
    /// The secret keys need the user's screen lock first.
    AuthenticationRequired,
    /// The encryption has no integrity protection, or the check failed: refused (EFAIL).
    NotIntegrityProtected,
    /// The structure or the OpenPGP data is malformed.
    Malformed,
    /// It's past a size or nesting limit.
    OverLimit,
    /// It uses something this version doesn't support.
    Unsupported,
    /// One of the user's keys is damaged, and none of the others decrypts it.
    KeyDamaged,
}

/// What the message's signature says.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CryptoSignature {
    /// It isn't signed.
    None,
    /// It verifies by a known key.
    Valid {
        /// The signer's primary key fingerprint, upper-case hex.
        fingerprint: String,
        /// Whether that key is the one on file for the sender.
        on_file_for_sender: bool,
    },
    /// None of the known keys made it.
    UnknownKey {
        /// The issuer it names (a fingerprint or a 64-bit key id), if any.
        key_id: Option<String>,
    },
    /// It doesn't verify: the content or the signature was changed.
    Bad {
        /// The claimed signer's fingerprint.
        fingerprint: String,
    },
    /// It verifies, but the key had expired when it was made.
    KeyExpired {
        /// The signer's fingerprint.
        fingerprint: String,
    },
    /// It verifies, but the key is revoked.
    KeyRevoked {
        /// The signer's fingerprint.
        fingerprint: String,
    },
    /// It verifies, but the signature itself has expired.
    Expired {
        /// The signer's fingerprint.
        fingerprint: String,
    },
    /// It verifies, over a hash that's no longer safe (RFC 9580 §9.5).
    WeakHash {
        /// The signer's fingerprint.
        fingerprint: String,
    },
    /// The signature data couldn't be read.
    Unreadable,
}

/// How much of what's shown the protection covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CryptoCoverage {
    /// All of it.
    Whole,
    /// Only part of it: other parts or text sit beside the protected part. Those must be shown
    /// apart from it, never in the same document (EFAIL). Until the body is built from the
    /// protected part (#526, before #529 shows any of this), `MessageDetail::body` still holds the
    /// whole message, so no signature or encryption may be shown as covering it.
    Partial,
}

impl From<pgp::CannotDecrypt> for CannotDecryptReason {
    fn from(r: pgp::CannotDecrypt) -> Self {
        use pgp::CannotDecrypt as C;
        match r {
            C::NoSecretKey => Self::NoSecretKey,
            C::KeysUnavailable => Self::KeysUnavailable,
            C::AuthenticationRequired => Self::AuthenticationRequired,
            C::NotIntegrityProtected => Self::NotIntegrityProtected,
            C::Malformed => Self::Malformed,
            C::OverLimit => Self::OverLimit,
            C::Unsupported => Self::Unsupported,
            C::KeyDamaged => Self::KeyDamaged,
        }
    }
}

impl From<pgp::Encryption> for CryptoEncryption {
    fn from(e: pgp::Encryption) -> Self {
        match e {
            pgp::Encryption::None => Self::None,
            pgp::Encryption::Decrypted => Self::Decrypted,
            pgp::Encryption::CannotDecrypt(r) => Self::CannotDecrypt { reason: r.into() },
        }
    }
}

impl From<pgp::Signature> for CryptoSignature {
    fn from(s: pgp::Signature) -> Self {
        use pgp::Signature as S;
        match s {
            S::None => Self::None,
            S::Valid {
                fingerprint,
                binding,
            } => Self::Valid {
                fingerprint,
                on_file_for_sender: binding == pgp::Binding::OnFileForSender,
            },
            S::UnknownKey { key_id } => Self::UnknownKey { key_id },
            S::Bad { fingerprint } => Self::Bad { fingerprint },
            S::KeyExpired { fingerprint } => Self::KeyExpired { fingerprint },
            S::KeyRevoked { fingerprint } => Self::KeyRevoked { fingerprint },
            S::Expired { fingerprint } => Self::Expired { fingerprint },
            S::WeakHash { fingerprint } => Self::WeakHash { fingerprint },
            S::Unreadable => Self::Unreadable,
        }
    }
}

impl From<pgp::CryptoStatus> for CryptoStatus {
    fn from(s: pgp::CryptoStatus) -> Self {
        Self {
            encryption: s.encryption.into(),
            signature: s.signature.into(),
            coverage: match s.coverage {
                pgp::Coverage::Whole => CryptoCoverage::Whole,
                pgp::Coverage::Partial => CryptoCoverage::Partial,
            },
        }
    }
}
