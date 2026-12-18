//! What a protected message's protection says, for the reader: OpenPGP (#526) and S/MIME (#667).
//!
//! Plain FFI copies of `mailcrane_core::pgp::CryptoStatus`: codes only, never library text. The
//! app shows them behind the crypto flag (#529, #669).
//!
//! OpenPGP signatures are checked against every key in `pgp_keys`. An encrypted message is
//! decrypted with the user's secret keys, unwrapped through the key wrap the app installed
//! (#1425), in memory only: the opened content is shown and dropped (zeroised), never stored. A
//! decrypted body is built from the decrypted part alone, so unprotected parts beside it never
//! share its document (EFAIL); see [`CryptoCoverage::Partial`].
//!
//! S/MIME is opened with the account's own certificates, whose keys stay in the platform
//! keystore, and the platform's path validator, both the app installed
//! ([`crate::smime_keys::installed`], #666). Content decrypted from AES-CBC with no signature over
//! all of it is [`CryptoStatus::text_only`]: shown as plain text, links not made clickable, no
//! inline or remote images (docs/encryption.md, "Reading rules").

use std::sync::Arc;

use mailcrane_core::pgp;
use mailcrane_core::secret_at_rest::KeyWrap;
use mailcrane_core::smime;
use mailcrane_mime::protected::{self, Protection};
use mailcrane_smime::ChainStatus;
use mailcrane_store::{AccountId, MessageId, Store};

use crate::smime_keys::{ForeignSmimeKeys, SmimeChainStatus};

/// Which standard protects a stored message, as far as opening it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// OpenPGP, or a structure that can't be read (OpenPGP's opening says it's malformed).
    OpenPgp,
    /// S/MIME. `clear_signed` when it's a top-level `multipart/signed`: its content is the
    /// stored message itself, so the reader shows that, as for OpenPGP.
    Smime { clear_signed: bool },
}

/// What protects `raw`, if anything [`open_protected`] opens: `None` for plain mail and for a
/// message whose MIME structure can't be read.
pub(crate) fn protection_kind(raw: &[u8]) -> Option<Kind> {
    match protected::protection(raw) {
        Ok(Protection::None) | Err(protected::ProtectionError::Mime(_)) => None,
        Ok(Protection::SmimeSigned(_)) => Some(Kind::Smime { clear_signed: true }),
        Ok(Protection::SmimeEnveloped(_) | Protection::SmimeOpaque(_)) => Some(Kind::Smime {
            clear_signed: false,
        }),
        Ok(_) | Err(_) => Some(Kind::OpenPgp),
    }
}

/// [`open_protected`] if `raw` has protection, for tests: the app's reads go through
/// [`crate::opened_cache`], which checks protection itself.
#[cfg(test)]
pub(crate) fn open_message(
    store: &Store,
    kw: Option<&Arc<dyn KeyWrap>>,
    raw: &[u8],
    from: &str,
) -> Option<pgp::Opened> {
    let kind = protection_kind(raw)?;
    open_protected(store, kw, MessageId(0), kind, raw, from)
}

/// Opens the stored message `id`, `raw`, sent by `from`, whose protection is `kind`
/// ([`protection_kind`], so it isn't parsed for that again, #1514 review): `None` if its
/// protection couldn't be worked out. Protection is extra, so the message opens either way.
///
/// `kw` is the app's key wrap (`None` before [`crate::key_wrap::install_key_wrap`]). Secret keys
/// are unwrapped only when the message is encrypted, so a signed message never raises a
/// screen-lock prompt. S/MIME uses [`crate::smime_keys::installed`]. Unwrapping and the keystore
/// may block: call this off the main thread and async workers.
pub(crate) fn open_protected(
    store: &Store,
    kw: Option<&Arc<dyn KeyWrap>>,
    id: MessageId,
    kind: Kind,
    raw: &[u8],
    from: &str,
) -> Option<pgp::Opened> {
    match kind {
        Kind::OpenPgp => open_openpgp(store, kw, raw, from),
        Kind::Smime { clear_signed } => open_smime(
            store,
            &crate::smime_keys::installed(),
            id,
            clear_signed,
            raw,
            from,
            unix_now(),
        ),
    }
}

fn open_openpgp(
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

/// The account message `id` belongs to: `None` if the message or its folder is gone.
pub(crate) fn account_of(store: &Store, id: MessageId) -> Option<AccountId> {
    let header = store.get_message_header(id).ok()??;
    let folder = store.get_folder(header.details.folder_id).ok()??;
    Some(folder.details.account_id)
}

/// Opens an S/MIME message of the account message `id` belongs to with `keys` (the installed
/// ones; tests pass their own), validating chains at `now`. A signer's certificate is stored as a
/// correspondent's only after a valid, trusted signature naming the sender
/// ([`smime::open::open_stored`]).
pub(crate) fn open_smime(
    store: &Store,
    keys: &ForeignSmimeKeys,
    id: MessageId,
    clear_signed: bool,
    raw: &[u8],
    from: &str,
    now: i64,
) -> Option<pgp::Opened> {
    let Some(account) = account_of(store, id) else {
        tracing::debug!("no account for the message: S/MIME not opened");
        return None;
    };
    let mut opened = match smime::open::open_stored(store, account, keys, keys, raw, from, now) {
        Ok(opened) => opened?,
        Err(e) => {
            // Error codes only (AGENTS.md §4.4).
            tracing::warn!(error = %e, "certificates unreadable: message opened unprotected");
            return None;
        }
    };
    if clear_signed && opened.status.encryption == pgp::Encryption::None {
        // A clear-signed message is shown as received, as OpenPGP's is: the signed part is in it,
        // and the signature part is hidden as a protocol part. The copy is dropped (zeroised).
        opened.content = None;
    }
    if !keys.is_installed() {
        // A call that raced app start-up: the keys aren't lost, only not there yet. Transient,
        // as OpenPGP's is without a key wrap ([`open_without_secrets`]), so never kept.
        if let pgp::Encryption::CannotDecrypt(pgp::CannotDecrypt::KeysUnavailable) =
            opened.status.encryption
        {
            opened.status.encryption =
                pgp::Encryption::CannotDecrypt(pgp::CannotDecrypt::Unsupported);
        }
    }
    Some(opened)
}

/// The opened content the reader shows in place of the stored message: decrypted content, or an
/// opaque-signed S/MIME message's (its signed-data holds the only copy). `None` when the stored
/// message is shown as received: only signed in a way the stored message shows, or not
/// decrypted.
pub(crate) fn shown_content(opened: &pgp::Opened) -> Option<&pgp::Content> {
    let content = opened.content.as_ref()?;
    match opened.status.encryption {
        pgp::Encryption::Decrypted => Some(content),
        // [`open_smime`] drops a clear-signed message's copy, so this is opaque-signed.
        pgp::Encryption::None if opened.status.scheme == pgp::Scheme::Smime => Some(content),
        _ => None,
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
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
    /// What only S/MIME says: `Some` exactly when it's S/MIME (#667). `None` is OpenPGP.
    #[uniffi(default = None)]
    pub smime: Option<SmimeCryptoDetail>,
    /// Whether what's shown may only be shown as text (#667, EFAIL): S/MIME decrypted from
    /// AES-CBC with no signature over all of it. The body comes as [`crate::messages::MessageBody::Plain`]
    /// and the app doesn't make its links clickable: a CBC gadget can plant a link that carries
    /// the plaintext out.
    #[uniffi(default = false)]
    pub text_only: bool,
}

/// What only S/MIME says about a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct SmimeCryptoDetail {
    /// What protects the decrypted content from being changed: `None` when nothing was
    /// decrypted.
    pub integrity: Option<SmimeIntegrity>,
    /// The platform's verdict on the signer's certificate chain, when it was opened: `None` when
    /// no signer's certificate was found.
    pub chain: Option<SmimeChainStatus>,
    /// Always `false`: revocation is never checked (ADR 0015, decision 9).
    pub revocation_checked: bool,
}

/// What protects decrypted S/MIME content from being changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SmimeIntegrity {
    /// Nothing: AES-CBC with no valid signature over all of it. Shown as text only.
    Unauthenticated,
    /// AES-CBC, with a signature inside that verifies over all of the decrypted content.
    SignedInside,
    /// AES-GCM: the tag was checked before anything was shown.
    Authenticated,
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
        let text_only = s.text_only();
        Self {
            encryption: s.encryption.into(),
            signature: s.signature.into(),
            coverage: match s.coverage {
                pgp::Coverage::Whole => CryptoCoverage::Whole,
                pgp::Coverage::Partial => CryptoCoverage::Partial,
            },
            smime: s.smime.map(|d| SmimeCryptoDetail {
                integrity: d.integrity.map(|i| match i {
                    pgp::Integrity::Unauthenticated => SmimeIntegrity::Unauthenticated,
                    pgp::Integrity::SignedInside => SmimeIntegrity::SignedInside,
                    pgp::Integrity::Authenticated => SmimeIntegrity::Authenticated,
                }),
                chain: d.chain.map(|c| match c {
                    ChainStatus::Trusted => SmimeChainStatus::Trusted,
                    ChainStatus::Untrusted => SmimeChainStatus::Untrusted,
                    ChainStatus::Expired => SmimeChainStatus::Expired,
                    ChainStatus::NotYetValid => SmimeChainStatus::NotYetValid,
                    ChainStatus::Failed => SmimeChainStatus::Failed,
                }),
                revocation_checked: d.revocation_checked,
            }),
            text_only,
        }
    }
}

#[cfg(test)]
#[path = "crypto_status_tests.rs"]
mod tests;
