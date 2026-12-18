//! What an OpenPGP-protected message's protection says, for the reader (#526).
//!
//! Plain FFI copies of `mailcrane_core::pgp::CryptoStatus`: codes only, never library text. The
//! app shows them behind the crypto flag (#529).
//!
//! Signatures are checked against every key in `pgp_keys`. An encrypted message is decrypted with
//! the user's secret keys, unwrapped through the key wrap the app installed (#1425), in memory
//! only: the opened content is shown and dropped (zeroised), never stored. A decrypted body is
//! built from the decrypted part alone, so unprotected parts beside it never share its document
//! (EFAIL); see [`CryptoCoverage::Partial`].

use std::sync::Arc;

use mailcrane_core::pgp;
use mailcrane_core::secret_at_rest::KeyWrap;
use mailcrane_mime::protected::{self, Protection};
use mailcrane_store::Store;

/// Whether `raw` has OpenPGP protection that [`open_message`] opens: not for plain mail, nor for
/// a message whose structure can't be read. S/MIME isn't opened here yet: that waits for the key
/// operations the app installs (#666), so it reads as it did before #667.
pub(crate) fn is_protected(raw: &[u8]) -> bool {
    !matches!(
        protected::protection(raw),
        Ok(Protection::None
            | Protection::SmimeEnveloped(_)
            | Protection::SmimeSigned(_)
            | Protection::SmimeOpaque(_))
            | Err(protected::ProtectionError::Mime(_))
    )
}

/// [`open_protected`] if `raw` has OpenPGP protection, for tests: the app's reads go through
/// [`crate::opened_cache`], which checks protection itself.
#[cfg(test)]
pub(crate) fn open_message(
    store: &Store,
    kw: Option<&Arc<dyn KeyWrap>>,
    raw: &[u8],
    from: &str,
) -> Option<pgp::Opened> {
    if !is_protected(raw) {
        return None;
    }
    open_protected(store, kw, raw, from)
}

/// Opens the stored message `raw` sent by `from`, which [`is_protected`] already said yes to (so
/// it isn't parsed for that again, #1514 review): `None` if its protection couldn't be worked
/// out. Protection is extra, so the message opens either way.
///
/// `kw` is the app's key wrap (`None` before [`crate::key_wrap::install_key_wrap`]). Secret keys
/// are unwrapped only when the message is encrypted, so a signed message never raises a
/// screen-lock prompt. Unwrapping may block: call this off the main thread and async workers.
pub(crate) fn open_protected(
    store: &Store,
    kw: Option<&Arc<dyn KeyWrap>>,
    raw: &[u8],
    from: &str,
) -> Option<pgp::Opened> {
    let opened = match kw {
        Some(kw) => pgp::open_stored(store, kw.as_ref(), raw, from),
        None => open_without_secrets(store, raw, from),
    };
    match opened {
        Ok(opened) => opened,
        Err(e) => {
            // Error codes only (AGENTS.md §4.4).
            tracing::warn!(error = %e, "keys unreadable: message opened unprotected");
            None
        }
    }
}

/// Checks signatures only: no key wrap is installed yet (a call that raced app start-up), so no
/// secret key can be unwrapped. That's transient, so the reason is `Unsupported`, never
/// `KeysUnavailable`, which says the keys are lost.
fn open_without_secrets(
    store: &Store,
    raw: &[u8],
    from: &str,
) -> Result<Option<pgp::Opened>, pgp::PgpError> {
    let rows = store.pgp_keys()?;
    let keys: Vec<pgp::PublicKey<'_>> = rows
        .iter()
        .map(|row| pgp::PublicKey {
            key: &row.public_key,
            // Every key in `pgp_keys` was imported or made by the user (ADR 0010).
            on_file: true,
        })
        .collect();
    // Only a layer that may be for one of the user's secret keys waits for the key wrap; one for
    // others is `NoSecretKey`, as it is once the key wrap is installed.
    let mut secrets = |recipients: &pgp::Recipients| pgp::Secrets {
        keys: Vec::new(),
        missing: rows
            .iter()
            .any(|row| row.wrapped.is_some() && pgp::may_be_for(recipients, &row.public_key))
            .then_some(pgp::CannotDecrypt::Unsupported),
    };
    Ok(pgp::open_protected(raw, from, &keys, &mut secrets))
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
    /// It's encrypted only with a password, which this version can't open.
    PassphraseOnly,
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
    /// Only part of it: other parts or text sit beside the protected part. A message that's partly
    /// signed is shown as received, so its signature must not be shown as covering the body.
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
            C::PassphraseOnly => Self::PassphraseOnly,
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
