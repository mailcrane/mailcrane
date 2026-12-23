//! The platform private-key boundary (ADR 0015, decision 6).
//!
//! S/MIME private keys live only in the platform keystore (Android Keystore). Rust never holds
//! one past [`crate::pkcs12::parse`], which hands the PKCS #8 bytes straight to
//! [`SmimeKeyStore::import_private_key`]. Signing and key-transport decryption go through
//! [`SmimeKeyOps`] by alias. Rust has no production implementation of either trait: the only
//! in-Rust one is `test_ops`, test-only, and `tests/guards.rs` keeps it that way.

use thiserror::Error;
use zeroize::Zeroizing;

/// The private key's algorithm, as the keystore is told on import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAlgorithm {
    /// RSA, any size the keystore accepts.
    Rsa,
    /// ECDSA on P-256.
    EcdsaP256,
    /// ECDSA on P-384.
    EcdsaP384,
}

/// A signature over a digest the caller computed (RFC 5652 §5.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureAlgorithm {
    /// RSASSA-PKCS1-v1_5 with SHA-256 (RFC 8017 §8.2). The digest is 32 bytes.
    RsaPkcs1Sha256,
    /// RSASSA-PKCS1-v1_5 with SHA-384. The digest is 48 bytes.
    RsaPkcs1Sha384,
    /// RSASSA-PKCS1-v1_5 with SHA-512. The digest is 64 bytes.
    RsaPkcs1Sha512,
    /// ECDSA with SHA-256 (RFC 5753), DER-encoded `Ecdsa-Sig-Value`.
    EcdsaSha256,
    /// ECDSA with SHA-384, DER-encoded `Ecdsa-Sig-Value`.
    EcdsaSha384,
}

impl SignatureAlgorithm {
    /// The digest length this algorithm signs, in bytes.
    pub const fn digest_len(self) -> usize {
        match self {
            Self::RsaPkcs1Sha256 | Self::EcdsaSha256 => 32,
            Self::RsaPkcs1Sha384 | Self::EcdsaSha384 => 48,
            Self::RsaPkcs1Sha512 => 64,
        }
    }
}

/// An RSA key-transport padding (RFC 8551 §2.3, RFC 3560).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyTransport {
    /// RSAES-PKCS1-v1_5: what nearly every S/MIME client still sends.
    Pkcs1v15,
    /// RSAES-OAEP with SHA-1 and MGF1-SHA-1 (the RFC 3560 defaults).
    OaepSha1,
    /// RSAES-OAEP with SHA-256 and MGF1-SHA-256.
    OaepSha256,
}

/// Why a keystore operation failed. Never carries key material or the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum KeyOpsError {
    /// No key under that alias.
    #[error("no key under that alias")]
    AliasMissing,
    /// The key exists but the platform invalidated it (screen lock removed, biometrics changed).
    #[error("the key was invalidated")]
    Invalidated,
    /// The key needs the user to authenticate first.
    #[error("user authentication required")]
    AuthenticationRequired,
    /// The key can't do that operation or algorithm.
    #[error("operation not supported by this key")]
    Unsupported,
    /// The operation failed (bad padding, wrong digest length, keystore error).
    #[error("key operation failed: {reason}")]
    Failed {
        /// A fixed description, never derived from input or key bytes.
        reason: &'static str,
    },
}

/// Private-key operations, by alias. Implemented by the platform (Android Keystore through
/// UniFFI, #666) and, for tests only, by `test_ops::TestKeyOps`.
pub trait SmimeKeyOps: Send + Sync {
    /// Signs `digest`, which the caller computed with the algorithm's hash.
    fn sign(
        &self,
        alias: &str,
        algorithm: SignatureAlgorithm,
        digest: &[u8],
    ) -> Result<Vec<u8>, KeyOpsError>;

    /// Unwraps an RSA key-transport `encryptedKey` (RFC 5652 §6.2.1) into the content key.
    fn decrypt_key_transport(
        &self,
        alias: &str,
        padding: KeyTransport,
        wrapped: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, KeyOpsError>;

    /// Whether a key is stored under `alias`. It may still fail to work (a platform can
    /// invalidate a key and keep its entry, #2452): decrypt finds that out at the unwrap. A
    /// caller that chooses an own key to sign or send with asks a "usable" check instead (the
    /// FFI's `SendKeys` wraps the platform keys for that).
    fn has_key(&self, alias: &str) -> bool;

    /// The certificate chain stored with the key under `alias` at import (DER, leaf first, as
    /// [`SmimeKeyStore::import_private_key`] took it), so a signed message can carry the signer's
    /// intermediates (RFC 5652 §5.1: `certificates` is "intended to be sufficient to contain
    /// certification paths"; #2430). Reads certificates only: never the
    /// private key, never an unlock. `AliasMissing` when nothing is stored there. The default is
    /// an empty chain, for key operations that keep none: the message then carries the leaf
    /// alone, as before.
    fn certificate_chain(&self, _alias: &str) -> Result<Vec<Vec<u8>>, KeyOpsError> {
        Ok(Vec::new())
    }
}

/// The keystore's management side: import from PKCS #12, delete, list.
pub trait SmimeKeyStore: SmimeKeyOps {
    /// Imports a PKCS #8 private key with its certificate chain (leaf first, DER). The bytes are
    /// zeroised by the caller once this returns.
    fn import_private_key(
        &self,
        alias: &str,
        algorithm: KeyAlgorithm,
        pkcs8: &[u8],
        chain: &[Vec<u8>],
    ) -> Result<(), KeyOpsError>;

    /// Deletes the key under `alias`. Deleting a missing alias is not an error.
    fn delete_key(&self, alias: &str) -> Result<(), KeyOpsError>;

    /// The aliases stored.
    fn aliases(&self) -> Result<Vec<String>, KeyOpsError>;

    /// Whether an entry is stored under `alias`, usable or not, with a lookup that fails as an
    /// error rather than `false`: an import asks this before writing, so it never replaces a key
    /// it couldn't see (#666). The default is [`SmimeKeyOps::has_key`], for stores whose lookup
    /// can't fail.
    fn key_present(&self, alias: &str) -> Result<bool, KeyOpsError> {
        Ok(self.has_key(alias))
    }
}
