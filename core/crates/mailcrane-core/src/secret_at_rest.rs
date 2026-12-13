//! Secrets kept at rest in the store, wrapped by a key the platform holds (ADR 0010).
//!
//! The wrapping key never enters this process: on Android it's a non-extractable Keystore key, reached
//! through [`KeyWrap`], a UniFFI callback (#675). There is one key per [`WrapPolicy`], so the screen-lock
//! setting gates only the keys under it, never account passwords or tokens.
//!
//! Each blob is bound to what it is by its associated data ([`aad`]): a purpose label, a format version
//! and an id (for an OpenPGP secret key, its fingerprint). A blob copied onto another row, reused for
//! another purpose, or written in an older format fails to unwrap.
//!
//! This module is the only caller of [`KeyWrap`]. OpenPGP (#525) uses it; S/MIME doesn't, since its
//! private keys stay in the platform keystore (ADR 0015).

use std::fmt;

use zeroize::Zeroizing;

/// The format version in every AAD. A change to what's wrapped gets a new version.
pub const FORMAT_VERSION: u8 = 1;

/// Which platform key wraps a secret. Stored with the blob, so an unwrap uses the same key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WrapPolicy {
    /// Usable whenever the device is unlocked once (background-safe).
    Plain,
    /// Needs the screen lock within a validity window ("Require screen lock to decrypt").
    ScreenLock,
}

impl WrapPolicy {
    /// The stored code.
    pub fn code(self) -> i64 {
        match self {
            Self::Plain => 0,
            Self::ScreenLock => 1,
        }
    }

    /// From a stored code; `None` for an unknown one.
    pub fn from_code(code: i64) -> Option<Self> {
        match code {
            0 => Some(Self::Plain),
            1 => Some(Self::ScreenLock),
            _ => None,
        }
    }
}

/// Whether a policy's platform key exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    /// It exists and can be used.
    Present,
    /// It doesn't exist (never made, or gone).
    Missing,
}

/// Why wrapping or unwrapping failed. No variant carries secret material.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WrapError {
    /// The platform key is gone or permanently invalidated (a device transfer, the screen lock
    /// removed), or missing while blobs wrapped by it exist. What it wrapped can't be recovered.
    #[error("the wrapping key is gone or invalidated")]
    Invalidated,
    /// The key needs the user's screen lock first.
    #[error("the screen lock is needed first")]
    AuthenticationRequired,
    /// The blob doesn't unwrap with this key, AAD and nonce (tampered, or copied from elsewhere).
    #[error("the wrapped secret doesn't match")]
    Mismatch,
    /// Any other platform failure; `reason` is a short code, never a secret.
    #[error("wrapping failed: {reason}")]
    Failed {
        /// What went wrong, without any secret.
        reason: String,
    },
}

/// A wrapped secret: the nonce the platform chose, and the ciphertext with its tag.
#[derive(Clone, PartialEq, Eq)]
pub struct Wrapped {
    /// The AEAD nonce (96 bits for AES-GCM).
    pub nonce: Vec<u8>,
    /// The ciphertext and its authentication tag.
    pub ciphertext: Vec<u8>,
}

impl fmt::Debug for Wrapped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Wrapped")
            .field("nonce_len", &self.nonce.len())
            .field("ciphertext_len", &self.ciphertext.len())
            .finish()
    }
}

/// The platform's wrapping keys: AES-256-GCM, one non-extractable key per [`WrapPolicy`].
///
/// Implemented on Android over the Keystore (#675) and, for tests, by `mailcrane_testkit::MemoryKeyWrap`.
pub trait KeyWrap: Send + Sync {
    /// Whether the policy's key exists. A key that exists but is permanently invalidated is
    /// `Err(WrapError::Invalidated)`.
    fn key_state(&self, policy: WrapPolicy) -> Result<KeyState, WrapError>;

    /// Makes the policy's key if it doesn't exist. Atomic: two calls at once make one key, and a key
    /// that already exists is left as it is.
    fn create_key(&self, policy: WrapPolicy) -> Result<(), WrapError>;

    /// Deletes the policy's key, whether it's usable, invalidated or missing (a missing key is
    /// `Ok`). Whatever it wrapped can never be unwrapped again, so it's called only once nothing is
    /// wrapped under it (see [`wrap_secret`]).
    fn delete_key(&self, policy: WrapPolicy) -> Result<(), WrapError>;

    /// Encrypts `plaintext` with the policy's key and `aad`; the platform picks a fresh random nonce.
    /// A missing key is `Err(WrapError::Invalidated)`: this never makes one.
    fn wrap(&self, policy: WrapPolicy, aad: &[u8], plaintext: &[u8]) -> Result<Wrapped, WrapError>;

    /// Decrypts a blob made by [`KeyWrap::wrap`] with the same policy and `aad`. A missing key is
    /// `Err(WrapError::Invalidated)`; a wrong AAD, nonce or ciphertext is `Err(WrapError::Mismatch)`.
    fn unwrap(
        &self,
        policy: WrapPolicy,
        aad: &[u8],
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, WrapError>;
}

/// The associated data for a blob: `len(label) || label || version || len(id) || id`, with 2-byte
/// big-endian lengths. `None` if the label or id is longer than 65,535 bytes.
pub fn aad(label: &str, version: u8, id: &[u8]) -> Option<Vec<u8>> {
    let label_len = u16::try_from(label.len()).ok()?;
    let id_len = u16::try_from(id.len()).ok()?;
    let mut out = Vec::with_capacity(5 + label.len() + id.len());
    out.extend_from_slice(&label_len.to_be_bytes());
    out.extend_from_slice(label.as_bytes());
    out.push(version);
    out.extend_from_slice(&id_len.to_be_bytes());
    out.extend_from_slice(id);
    Some(out)
}

/// Wraps a secret for `label`/`id` under `policy`.
///
/// The policy's key is made only when it's missing **and** no blob under it exists
/// (`wrapped_rows_exist`); a key missing while blobs exist is [`WrapError::Invalidated`], never a new
/// key, which would orphan those blobs for good (ADR 0010). An invalidated key (the screen lock was
/// removed, say) is deleted and made again once no blob under it is left, so "remove unusable secret
/// keys" really does free the policy (#824 review).
pub fn wrap_secret(
    kw: &dyn KeyWrap,
    policy: WrapPolicy,
    label: &str,
    id: &[u8],
    plaintext: &[u8],
    wrapped_rows_exist: bool,
) -> Result<Wrapped, WrapError> {
    match kw.key_state(policy) {
        Ok(KeyState::Present) => {}
        Ok(KeyState::Missing) | Err(WrapError::Invalidated) if wrapped_rows_exist => {
            return Err(WrapError::Invalidated)
        }
        Ok(KeyState::Missing) => kw.create_key(policy)?,
        Err(WrapError::Invalidated) => {
            kw.delete_key(policy)?;
            kw.create_key(policy)?;
        }
        Err(e) => return Err(e),
    }
    let aad = aad(label, FORMAT_VERSION, id).ok_or_else(|| WrapError::Failed {
        reason: "aad too long".into(),
    })?;
    kw.wrap(policy, &aad, plaintext)
}

/// Unwraps a secret wrapped by [`wrap_secret`] for the same `label`/`id`/`policy`. A missing key is
/// [`WrapError::Invalidated`]: the secret can't be recovered.
pub fn unwrap_secret(
    kw: &dyn KeyWrap,
    policy: WrapPolicy,
    label: &str,
    id: &[u8],
    wrapped: &Wrapped,
) -> Result<Zeroizing<Vec<u8>>, WrapError> {
    if kw.key_state(policy)? == KeyState::Missing {
        return Err(WrapError::Invalidated);
    }
    let aad = aad(label, FORMAT_VERSION, id).ok_or_else(|| WrapError::Failed {
        reason: "aad too long".into(),
    })?;
    kw.unwrap(policy, &aad, &wrapped.nonce, &wrapped.ciphertext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aad_is_length_prefixed_and_versioned() {
        let a = aad("mailcrane/pgp-secret", 1, b"\x01\x02").unwrap();
        assert_eq!(&a[..2], &20u16.to_be_bytes());
        assert_eq!(&a[2..22], b"mailcrane/pgp-secret");
        assert_eq!(a[22], 1);
        assert_eq!(&a[23..25], &2u16.to_be_bytes());
        assert_eq!(&a[25..], b"\x01\x02");
    }

    #[test]
    fn different_labels_or_ids_never_share_an_aad() {
        // Length prefixes keep "ab"+"c" apart from "a"+"bc".
        assert_ne!(aad("ab", 1, b"c"), aad("a", 1, b"bc"));
        assert_ne!(
            aad("mailcrane/pgp-secret", 1, b"x"),
            aad("mailcrane/smime-key", 1, b"x")
        );
        assert_ne!(aad("l", 1, b"x"), aad("l", 2, b"x"));
    }

    #[test]
    fn an_oversized_id_has_no_aad() {
        assert!(aad("l", 1, &vec![0u8; 70_000]).is_none());
    }

    #[test]
    fn wrapped_debug_shows_only_lengths() {
        let w = Wrapped {
            nonce: vec![9; 12],
            ciphertext: b"secret-looking".to_vec(),
        };
        let printed = format!("{w:?}");
        assert!(!printed.contains("secret"));
        assert!(printed.contains("ciphertext_len"));
    }

    #[test]
    fn policy_codes_round_trip() {
        for p in [WrapPolicy::Plain, WrapPolicy::ScreenLock] {
            assert_eq!(WrapPolicy::from_code(p.code()), Some(p));
        }
        assert_eq!(WrapPolicy::from_code(7), None);
    }
}
