//! The platform's S/MIME private keys and certificate path validator (ADR 0015, decisions 6 and
//! 8), implemented by the app and handed to the core at start-up: the bridge from the Android
//! Keystore and the platform PKIX validator to `mailcrane-smime`'s [`SmimeKeyStore`] and
//! [`ChainValidator`] (#666).
//!
//! The app implements [`PlatformSmimeKeys`] (`GuardedSmimeKeys` over `KeystoreSmimeKeys` and
//! `PlatformCertValidator`) and calls [`install_smime_keys`]. The rest of the FFI reaches it only
//! through [`installed`], which adapts it ([`ForeignSmimeKeys`]) and checks what it returns, so a
//! buggy implementation gives an error, never an empty signature or an over-long content key.
//! Before anything is installed every call fails with `Failed`, [`SmimeKeyOps::has_key`] is false
//! and [`ChainValidator::validate`] is [`ChainStatus::Failed`]: never `AliasMissing` or
//! `Untrusted`, which would read as a definitive answer.
//!
//! Errors never carry a secret: [`SmimeKeysError`] holds a variant and, for `Failed`, a short
//! code. Core's [`KeyOpsError::Failed`] takes a `&'static str`, so a code the adapter doesn't know
//! becomes `"platform"`; an exception the app didn't map becomes `"unexpected callback error"`
//! and its text is dropped. A key-transport failure is always `Failed { reason: "decrypt" }`, one
//! code whatever went wrong, so the caller learns nothing about the padding (decision 7).
//!
//! # Memory, honestly
//!
//! As `key_wrap`: the content key `decrypt_key_transport` returns is moved into [`Zeroizing`] at
//! once. The PKCS #8 bytes passed to `import_private_key` are copied once into the `Vec<u8>`
//! handed to UniFFI, which takes it by value and frees it, and its own transit buffer, without
//! zeroing: neither is the core's to wipe (the caller's bytes are, and `import_pkcs12` wipes
//! them). The Kotlin `ByteArray` is zeroed by `GuardedSmimeKeys` in `finally`. The key crosses process memory only at import; sign and decrypt use it by alias.

use std::fmt;
use std::sync::{Arc, RwLock};

use mailcrane_smime::{
    ChainStatus, ChainUsage, ChainValidator, KeyAlgorithm, KeyOpsError, KeyTransport,
    SignatureAlgorithm, SmimeKeyOps, SmimeKeyStore, MAX_CERTS_PER_MESSAGE, MAX_CERT_BYTES,
};
use zeroize::Zeroizing;

/// What every S/MIME keystore alias starts with (`mailcrane_core::smime::key_alias`).
const ALIAS_PREFIX: &str = "mailcrane-smime-";

/// The longest alias the adapter accepts back from `aliases`: the prefix, a 20-digit account id,
/// a dash and a 64-character fingerprint fit with room to spare.
const MAX_ALIAS_LEN: usize = 128;

/// The longest signature accepted: RSA 8192. An ECDSA P-384 DER signature is at most 104 bytes.
const MAX_SIGNATURE_BYTES: usize = 1024;

/// The longest content key accepted from a key-transport decryption. CMS content keys are 16 to
/// 32 bytes (AES), 24 for 3DES.
const MAX_CONTENT_KEY_BYTES: usize = 64;

/// The codes a `Failed` from the platform may carry through to core, which takes a
/// `&'static str`. Anything else becomes `"platform"`.
const KNOWN_REASONS: &[&str] = &[
    "decrypt",
    "sign",
    "digest length",
    "keystore",
    "import",
    "MainThread",
    "unexpected callback error",
];

/// The private key's algorithm, as `mailcrane-smime`'s [`KeyAlgorithm`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SmimeKeyAlgorithm {
    /// RSA, any size the keystore accepts.
    Rsa,
    /// ECDSA on P-256 (sign only).
    EcdsaP256,
    /// ECDSA on P-384 (sign only).
    EcdsaP384,
}

impl From<KeyAlgorithm> for SmimeKeyAlgorithm {
    fn from(algorithm: KeyAlgorithm) -> Self {
        match algorithm {
            KeyAlgorithm::Rsa => Self::Rsa,
            KeyAlgorithm::EcdsaP256 => Self::EcdsaP256,
            KeyAlgorithm::EcdsaP384 => Self::EcdsaP384,
        }
    }
}

/// A signature over a digest the core computed, as `mailcrane-smime`'s [`SignatureAlgorithm`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SmimeSignatureAlgorithm {
    /// RSASSA-PKCS1-v1_5 with SHA-256 (RFC 8017 §8.2): the platform prepends the DigestInfo.
    RsaPkcs1Sha256,
    /// RSASSA-PKCS1-v1_5 with SHA-384.
    RsaPkcs1Sha384,
    /// RSASSA-PKCS1-v1_5 with SHA-512.
    RsaPkcs1Sha512,
    /// ECDSA with SHA-256, DER `Ecdsa-Sig-Value`.
    EcdsaSha256,
    /// ECDSA with SHA-384, DER `Ecdsa-Sig-Value`.
    EcdsaSha384,
}

impl From<SignatureAlgorithm> for SmimeSignatureAlgorithm {
    fn from(algorithm: SignatureAlgorithm) -> Self {
        match algorithm {
            SignatureAlgorithm::RsaPkcs1Sha256 => Self::RsaPkcs1Sha256,
            SignatureAlgorithm::RsaPkcs1Sha384 => Self::RsaPkcs1Sha384,
            SignatureAlgorithm::RsaPkcs1Sha512 => Self::RsaPkcs1Sha512,
            SignatureAlgorithm::EcdsaSha256 => Self::EcdsaSha256,
            SignatureAlgorithm::EcdsaSha384 => Self::EcdsaSha384,
        }
    }
}

/// An RSA key-transport padding, as `mailcrane-smime`'s [`KeyTransport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SmimeKeyTransport {
    /// RSAES-PKCS1-v1_5.
    Pkcs1v15,
    /// RSAES-OAEP with SHA-1 and MGF1-SHA-1.
    OaepSha1,
    /// RSAES-OAEP with SHA-256 and MGF1-SHA-256. `Unsupported` where the platform can't do
    /// MGF1-SHA-256 (ADR 0015, amendment of #666).
    OaepSha256,
}

impl From<KeyTransport> for SmimeKeyTransport {
    fn from(padding: KeyTransport) -> Self {
        match padding {
            KeyTransport::Pkcs1v15 => Self::Pkcs1v15,
            KeyTransport::OaepSha1 => Self::OaepSha1,
            KeyTransport::OaepSha256 => Self::OaepSha256,
        }
    }
}

/// What a chain is validated for, as `mailcrane-smime`'s [`ChainUsage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SmimeChainUsage {
    /// Verifying a signature made with the leaf.
    Signing,
    /// Encrypting to the leaf.
    Encryption,
}

impl From<ChainUsage> for SmimeChainUsage {
    fn from(usage: ChainUsage) -> Self {
        match usage {
            ChainUsage::Signing => Self::Signing,
            ChainUsage::Encryption => Self::Encryption,
        }
    }
}

/// The platform validator's verdict, as `mailcrane-smime`'s [`ChainStatus`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SmimeChainStatus {
    /// A path to a trusted root, every certificate valid at the time asked.
    Trusted,
    /// No path to a trusted root.
    Untrusted,
    /// A certificate on the path had expired at the time asked.
    Expired,
    /// A certificate on the path wasn't valid yet at the time asked.
    NotYetValid,
    /// The validator couldn't run (unparsable input, a platform error).
    Failed,
}

impl From<SmimeChainStatus> for ChainStatus {
    fn from(status: SmimeChainStatus) -> Self {
        match status {
            SmimeChainStatus::Trusted => Self::Trusted,
            SmimeChainStatus::Untrusted => Self::Untrusted,
            SmimeChainStatus::Expired => Self::Expired,
            SmimeChainStatus::NotYetValid => Self::NotYetValid,
            SmimeChainStatus::Failed => Self::Failed,
        }
    }
}

/// Why the platform's S/MIME key operation failed, as `mailcrane-smime`'s [`KeyOpsError`]. No
/// variant carries key material, a digest or the input.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum SmimeKeysError {
    /// No key under that alias.
    #[error("no key under that alias")]
    AliasMissing,
    /// The key exists but the platform invalidated it.
    #[error("the key was invalidated")]
    Invalidated,
    /// The key needs the user to authenticate first. Never shown by the callback.
    #[error("user authentication required")]
    AuthenticationRequired,
    /// The key can't do that operation or algorithm (an EC key asked to decrypt, an OAEP digest
    /// the platform lacks).
    #[error("operation not supported by this key")]
    Unsupported,
    /// Anything else. `reason` is a short code, never an exception's message: `"decrypt"` for
    /// every key-transport failure.
    #[error("key operation failed: {reason}")]
    Failed {
        /// What went wrong, without any secret.
        reason: String,
    },
}

impl SmimeKeysError {
    /// The variant's name, the only part of an error the adapter may log.
    fn variant(&self) -> &'static str {
        match self {
            Self::AliasMissing => "AliasMissing",
            Self::Invalidated => "Invalidated",
            Self::AuthenticationRequired => "AuthenticationRequired",
            Self::Unsupported => "Unsupported",
            Self::Failed { .. } => "Failed",
        }
    }
}

impl From<uniffi::UnexpectedUniFFICallbackError> for SmimeKeysError {
    /// The error's text is the app exception's own message, which may hold anything, so it's
    /// dropped.
    fn from(_: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Failed {
            reason: "unexpected callback error".to_owned(),
        }
    }
}

impl From<SmimeKeysError> for KeyOpsError {
    fn from(err: SmimeKeysError) -> Self {
        match err {
            SmimeKeysError::AliasMissing => Self::AliasMissing,
            SmimeKeysError::Invalidated => Self::Invalidated,
            SmimeKeysError::AuthenticationRequired => Self::AuthenticationRequired,
            SmimeKeysError::Unsupported => Self::Unsupported,
            SmimeKeysError::Failed { reason } => Self::Failed {
                reason: KNOWN_REASONS
                    .iter()
                    .find(|known| **known == reason)
                    .copied()
                    .unwrap_or("platform"),
            },
        }
    }
}

/// The platform's S/MIME keys and path validator, implemented in Kotlin over AndroidKeyStore and
/// `CertPathBuilder("PKIX")` (#666). Mirrors `mailcrane-smime`'s [`SmimeKeyStore`] and
/// [`ChainValidator`].
///
/// Every method is called off the main thread; it may block; it must be thread-safe; it never
/// logs a key, a digest, a wrapped or unwrapped key, or a certificate; it never shows UI. An FFI
/// entry point that calls it is a sync export that Kotlin calls on `Dispatchers.IO`, or runs it in
/// `tokio::task::spawn_blocking`.
#[uniffi::export(with_foreign)]
pub trait PlatformSmimeKeys: Send + Sync {
    /// Stores the PKCS #8 private key with its certificate chain (leaf first, DER) under `alias`,
    /// non-extractable, StrongBox first. An existing entry under `alias` is replaced (core never
    /// asks for that: it keeps an existing key). The app zeroes `pkcs8` once stored.
    fn import_private_key(
        &self,
        alias: String,
        algorithm: SmimeKeyAlgorithm,
        pkcs8: Vec<u8>,
        chain: Vec<Vec<u8>>,
    ) -> Result<(), SmimeKeysError>;

    /// Deletes the entry under `alias`; a missing one is `Ok`.
    fn delete_key(&self, alias: String) -> Result<(), SmimeKeysError>;

    /// The aliases stored that start with `mailcrane-smime-`, and no other name.
    fn aliases(&self) -> Result<Vec<String>, SmimeKeysError>;

    /// Whether an entry is stored under `alias`, usable or not. A lookup that fails is an error,
    /// never `false`: the core imports a key only when this is `Ok(false)`.
    fn has_key(&self, alias: String) -> Result<bool, SmimeKeysError>;

    /// Whether the key under `alias` can be used now: stored, loaded, and an operation starts
    /// with it (#2452; Android reports an invalidated key at `Signature.initSign`, rarely at
    /// `getKey`). A key the platform has permanently invalidated keeps its entry, so
    /// [`Self::has_key`] is still true for it; this is `Ok(false)` or `Err(Invalidated)`. A
    /// missing entry is `Ok(false)` or `Err(AliasMissing)`. A store that can't answer is an
    /// error (`Failed`), never `Ok(false)`.
    ///
    /// The probe must not leave a keystore operation open (#2469 review): Android signs an
    /// all-zero digest to the end and drops the result. Cost: one key load and one finished
    /// signature per call. The core asks it once per own certificate when it chooses a scheme,
    /// sends, or lists the certificates, never to decrypt, and never caches the answer: a key
    /// can be invalidated between two calls.
    fn key_usable(&self, alias: String) -> Result<bool, SmimeKeysError>;

    /// Whether the key under `alias` is inside secure hardware (`KeyInfo.isInsideSecureHardware`).
    /// A missing key or a failed lookup is `false`.
    fn hardware_backed(&self, alias: String) -> bool;

    /// Signs `digest`, which the core computed with the algorithm's hash: RSA PKCS #1 v1.5 with
    /// the DigestInfo prefix prepended by the platform, or ECDSA giving a DER `Ecdsa-Sig-Value`.
    fn sign(
        &self,
        alias: String,
        algorithm: SmimeSignatureAlgorithm,
        digest: Vec<u8>,
    ) -> Result<Vec<u8>, SmimeKeysError>;

    /// Unwraps an RSA key-transport `encryptedKey`. Every failure to decrypt (bad padding, a wrong
    /// length, a provider error that isn't a typed key error) is `Failed { reason: "decrypt" }`.
    fn decrypt_key_transport(
        &self,
        alias: String,
        padding: SmimeKeyTransport,
        wrapped: Vec<u8>,
    ) -> Result<Vec<u8>, SmimeKeysError>;

    /// The certificate chain stored with the key under `alias` by [`Self::import_private_key`]
    /// (DER, leaf first; Android's `KeyStore.getCertificateChain`), so a signed message can carry
    /// the signer's intermediates (#2430). Reads certificates only: never the private key, never
    /// an unlock. A missing entry is `Err(AliasMissing)`.
    fn certificate_chain(&self, alias: String) -> Result<Vec<Vec<u8>>, SmimeKeysError>;

    /// Validates `chain` (leaf first, DER, unordered extras allowed) against the platform trust
    /// store at `at` (unix seconds), with revocation off and no network. Never throws: anything it
    /// can't run is `Failed`.
    fn validate_chain(
        &self,
        chain: Vec<Vec<u8>>,
        at: i64,
        usage: SmimeChainUsage,
    ) -> SmimeChainStatus;
}

/// The app's [`PlatformSmimeKeys`] adapted to `mailcrane-smime`'s [`SmimeKeyStore`] and
/// [`ChainValidator`], checking what it returns. With nothing installed (`None`), every call
/// fails as the module doc says.
pub struct ForeignSmimeKeys(Option<Arc<dyn PlatformSmimeKeys>>);

impl fmt::Debug for ForeignSmimeKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ForeignSmimeKeys")
            .field("installed", &self.0.is_some())
            .finish()
    }
}

const NOT_INSTALLED: KeyOpsError = KeyOpsError::Failed {
    reason: "no S/MIME keys installed",
};

/// Every key-transport failure the adapter itself finds: one code (decision 7).
const DECRYPT_FAILED: KeyOpsError = KeyOpsError::Failed { reason: "decrypt" };

/// Maps a platform error, logging only the call and the variant.
fn mapped(call: &'static str, err: SmimeKeysError) -> KeyOpsError {
    tracing::debug!(
        call,
        error = err.variant(),
        "platform S/MIME key call failed"
    );
    err.into()
}

fn bad_result(call: &'static str, err: KeyOpsError) -> KeyOpsError {
    tracing::debug!(call, "platform S/MIME key call gave a bad result");
    err
}

impl ForeignSmimeKeys {
    fn platform(&self) -> Result<&Arc<dyn PlatformSmimeKeys>, KeyOpsError> {
        self.0.as_ref().ok_or(NOT_INSTALLED)
    }

    /// Whether the app has installed its keys ([`install_smime_keys`]): before that, every call
    /// fails, and a failure says nothing about the keys themselves.
    pub fn is_installed(&self) -> bool {
        self.0.is_some()
    }

    /// Whether the key under `alias` can be used now (the platform's [`PlatformSmimeKeys::key_usable`]):
    /// `Ok(false)` for a missing or permanently invalidated key, which is no key at all for
    /// choosing a certificate; an error for a keystore that couldn't answer (not installed,
    /// `Failed`, `AuthenticationRequired`, `Unsupported`), which a send reports as
    /// `KeyUnavailable` rather than "no key". The platform signs once per call to find out, and
    /// it is never cached: a key can be invalidated between two calls.
    pub(crate) fn key_usable(&self, alias: &str) -> Result<bool, KeyOpsError> {
        match self.platform()?.key_usable(alias.to_owned()) {
            Ok(usable) => Ok(usable),
            Err(SmimeKeysError::Invalidated | SmimeKeysError::AliasMissing) => Ok(false),
            Err(e) => Err(mapped("key_usable", e)),
        }
    }

    /// Whether the key under `alias` is in secure hardware; `false` with nothing installed.
    pub fn hardware_backed(&self, alias: &str) -> bool {
        self.0
            .as_ref()
            .is_some_and(|p| p.hardware_backed(alias.to_owned()))
    }
}

impl SmimeKeyOps for ForeignSmimeKeys {
    fn sign(
        &self,
        alias: &str,
        algorithm: SignatureAlgorithm,
        digest: &[u8],
    ) -> Result<Vec<u8>, KeyOpsError> {
        let platform = self.platform()?;
        // Refused before the key is touched (decision 5).
        if digest.len() != algorithm.digest_len() {
            return Err(KeyOpsError::Failed {
                reason: "digest length",
            });
        }
        let signature = platform
            .sign(alias.to_owned(), algorithm.into(), digest.to_vec())
            .map_err(|e| mapped("sign", e))?;
        if signature.is_empty() || signature.len() > MAX_SIGNATURE_BYTES {
            return Err(bad_result(
                "sign",
                KeyOpsError::Failed {
                    reason: "bad sign result",
                },
            ));
        }
        Ok(signature)
    }

    fn decrypt_key_transport(
        &self,
        alias: &str,
        padding: KeyTransport,
        wrapped: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, KeyOpsError> {
        let platform = self.platform()?;
        // Moved straight into `Zeroizing`, never copied first.
        let key = Zeroizing::new(
            platform
                .decrypt_key_transport(alias.to_owned(), padding.into(), wrapped.to_vec())
                .map_err(|e| mapped("decrypt_key_transport", e))?,
        );
        if key.is_empty() || key.len() > MAX_CONTENT_KEY_BYTES {
            // `key` is zeroed as it drops, before the error is returned. The same code as any
            // other decryption failure, so a caller can't tell them apart.
            drop(key);
            return Err(bad_result("decrypt_key_transport", DECRYPT_FAILED));
        }
        Ok(key)
    }

    /// Whether a key is stored under `alias` (the platform's `has_key`), for the paths that use
    /// a key the message already names: decrypt (whose unwrap reports `Invalidated` itself,
    /// shown as keys unavailable) and registering a key just imported. Asking the platform's
    /// `key_usable` here would sign once per unwrap, and a busy keystore or one that wants the
    /// user to authenticate would read as no key instead of its real outcome (#2469 review).
    /// Where an own key is *chosen* (scheme choice, send, the certificate list), the FFI asks
    /// [`ForeignSmimeKeys::key_usable`] instead (#2452). A keystore that can't answer is
    /// `false` (logged by `mapped`).
    fn has_key(&self, alias: &str) -> bool {
        self.key_present(alias).unwrap_or(false)
    }

    /// The platform's chain for `alias`, refused whole when it is out of shape: empty, more
    /// certificates than one message or `.p12` may hold, or an entry larger than any certificate
    /// `parse_certificate` reads. A send treats any error as no chain and signs with the leaf
    /// alone.
    fn certificate_chain(&self, alias: &str) -> Result<Vec<Vec<u8>>, KeyOpsError> {
        let chain = self
            .platform()?
            .certificate_chain(alias.to_owned())
            .map_err(|e| mapped("certificate_chain", e))?;
        if chain.is_empty()
            || chain.len() > MAX_CERTS_PER_MESSAGE
            || chain
                .iter()
                .any(|c| c.is_empty() || c.len() > MAX_CERT_BYTES)
        {
            return Err(bad_result(
                "certificate_chain",
                KeyOpsError::Failed {
                    reason: "bad certificate_chain result",
                },
            ));
        }
        Ok(chain)
    }
}

impl SmimeKeyStore for ForeignSmimeKeys {
    fn import_private_key(
        &self,
        alias: &str,
        algorithm: KeyAlgorithm,
        pkcs8: &[u8],
        chain: &[Vec<u8>],
    ) -> Result<(), KeyOpsError> {
        self.platform()?
            .import_private_key(
                alias.to_owned(),
                algorithm.into(),
                // The one copy the core makes; UniFFI takes it and frees it unwiped (module doc).
                pkcs8.to_vec(),
                chain.to_vec(),
            )
            .map_err(|e| mapped("import_private_key", e))
    }

    /// Whether an entry is stored under `alias`, usable or not (the platform's `has_key`): an
    /// import must never replace a key it couldn't see (#666), invalidated or not. Choosing a
    /// key asks [`Self::key_usable`] instead.
    fn key_present(&self, alias: &str) -> Result<bool, KeyOpsError> {
        self.platform()?
            .has_key(alias.to_owned())
            .map_err(|e| mapped("has_key", e))
    }

    fn delete_key(&self, alias: &str) -> Result<(), KeyOpsError> {
        self.platform()?
            .delete_key(alias.to_owned())
            .map_err(|e| mapped("delete_key", e))
    }

    fn aliases(&self) -> Result<Vec<String>, KeyOpsError> {
        let all = self
            .platform()?
            .aliases()
            .map_err(|e| mapped("aliases", e))?;
        // The callback promises only S/MIME names; a name outside that is dropped, never acted on.
        let count = all.len();
        let ours: Vec<String> = all
            .into_iter()
            .filter(|a| a.starts_with(ALIAS_PREFIX) && a.len() <= MAX_ALIAS_LEN)
            .collect();
        if ours.len() != count {
            tracing::debug!(
                dropped = count - ours.len(),
                "platform S/MIME aliases held other names"
            );
        }
        Ok(ours)
    }
}

impl ChainValidator for ForeignSmimeKeys {
    fn validate(&self, chain: &[Vec<u8>], at: i64, usage: ChainUsage) -> ChainStatus {
        match &self.0 {
            Some(platform) => platform
                .validate_chain(chain.to_vec(), at, usage.into())
                .into(),
            None => ChainStatus::Failed,
        }
    }
}

type Slot = RwLock<Option<Arc<ForeignSmimeKeys>>>;

static SMIME_KEYS: Slot = RwLock::new(None);

fn install_into(slot: &Slot, keys: Arc<dyn PlatformSmimeKeys>) {
    let adapted = Arc::new(ForeignSmimeKeys(Some(keys)));
    match slot.write() {
        Ok(mut slot) => *slot = Some(adapted),
        // A poisoned lock still holds a valid Option: replace it.
        Err(poisoned) => *poisoned.into_inner() = Some(adapted),
    }
}

fn read_from(slot: &Slot) -> Arc<ForeignSmimeKeys> {
    let slot = match slot.read() {
        Ok(slot) => slot,
        Err(poisoned) => poisoned.into_inner(),
    };
    slot.clone()
        .unwrap_or_else(|| Arc::new(ForeignSmimeKeys(None)))
}

/// Give the core the app's S/MIME keys and path validator. Call once at start-up, before any
/// S/MIME call. Calling it again replaces the first.
#[uniffi::export]
pub fn install_smime_keys(keys: Arc<dyn PlatformSmimeKeys>) {
    // As `install_key_wrap`: tests use `install_into` on a slot of their own, so one test can't
    // change what another sees.
    #[cfg(test)]
    {
        drop(keys);
        panic!(
            "tests install S/MIME keys with install_into on their own slot, never the global one"
        );
    }
    #[cfg(not(test))]
    install_into(&SMIME_KEYS, keys);
}

/// The S/MIME keys and validator the app installed, for the rest of the FFI (#667 passes it as
/// `&dyn SmimeKeyOps` and `&dyn ChainValidator`). Never fails: before [`install_smime_keys`] it
/// is an adapter whose every call fails with `Failed`, whose `has_key` is false and whose
/// `validate` is `Failed`.
///
/// Its calls may block, so callers are sync exports run on `Dispatchers.IO` or run inside
/// `tokio::task::spawn_blocking`; never on an async worker or the main thread.
pub fn installed() -> Arc<ForeignSmimeKeys> {
    read_from(&SMIME_KEYS)
}

/// The user's own keys for opening a protected message as a draft, a reply or a forward
/// (#2433, #2443): the OpenPGP key wrap when one is installed, and the installed S/MIME keys
/// (`smime`, from [`installed`]) always, so an S/MIME message opens without a key wrap too.
pub(crate) fn own_keys<'a>(
    kw: Option<&'a dyn mailcrane_core::secret_at_rest::KeyWrap>,
    smime: &'a ForeignSmimeKeys,
) -> mailcrane_core::drafts::OwnKeys<'a> {
    mailcrane_core::drafts::OwnKeys {
        pgp: kw,
        smime: Some(mailcrane_core::drafts::SmimeAccess {
            ops: smime,
            validator: smime,
        }),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use std::sync::Mutex;

    use mailcrane_smime::test_ops::{TestChainValidator, TestKeyOps};

    /// What the fake gets wrong on purpose.
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub(crate) enum Bad {
        None,
        EmptySignature,
        HugeSignature,
        EmptyKey,
        HugeKey,
        ForeignAliases,
        EmptyChain,
        LongChain,
        HugeCertificate,
    }

    fn platform_error(err: KeyOpsError) -> SmimeKeysError {
        match err {
            KeyOpsError::AliasMissing => SmimeKeysError::AliasMissing,
            KeyOpsError::Invalidated => SmimeKeysError::Invalidated,
            KeyOpsError::AuthenticationRequired => SmimeKeysError::AuthenticationRequired,
            KeyOpsError::Unsupported => SmimeKeysError::Unsupported,
            KeyOpsError::Failed { reason } => SmimeKeysError::Failed {
                reason: reason.to_owned(),
            },
        }
    }

    fn core_algorithm(a: SmimeKeyAlgorithm) -> KeyAlgorithm {
        match a {
            SmimeKeyAlgorithm::Rsa => KeyAlgorithm::Rsa,
            SmimeKeyAlgorithm::EcdsaP256 => KeyAlgorithm::EcdsaP256,
            SmimeKeyAlgorithm::EcdsaP384 => KeyAlgorithm::EcdsaP384,
        }
    }

    fn core_signature(a: SmimeSignatureAlgorithm) -> SignatureAlgorithm {
        match a {
            SmimeSignatureAlgorithm::RsaPkcs1Sha256 => SignatureAlgorithm::RsaPkcs1Sha256,
            SmimeSignatureAlgorithm::RsaPkcs1Sha384 => SignatureAlgorithm::RsaPkcs1Sha384,
            SmimeSignatureAlgorithm::RsaPkcs1Sha512 => SignatureAlgorithm::RsaPkcs1Sha512,
            SmimeSignatureAlgorithm::EcdsaSha256 => SignatureAlgorithm::EcdsaSha256,
            SmimeSignatureAlgorithm::EcdsaSha384 => SignatureAlgorithm::EcdsaSha384,
        }
    }

    fn core_transport(p: SmimeKeyTransport) -> KeyTransport {
        match p {
            SmimeKeyTransport::Pkcs1v15 => KeyTransport::Pkcs1v15,
            SmimeKeyTransport::OaepSha1 => KeyTransport::OaepSha1,
            SmimeKeyTransport::OaepSha256 => KeyTransport::OaepSha256,
        }
    }

    fn platform_status(s: ChainStatus) -> SmimeChainStatus {
        match s {
            ChainStatus::Trusted => SmimeChainStatus::Trusted,
            ChainStatus::Untrusted => SmimeChainStatus::Untrusted,
            ChainStatus::Expired => SmimeChainStatus::Expired,
            ChainStatus::NotYetValid => SmimeChainStatus::NotYetValid,
            ChainStatus::Failed => SmimeChainStatus::Failed,
        }
    }

    fn core_usage(u: SmimeChainUsage) -> ChainUsage {
        match u {
            SmimeChainUsage::Signing => ChainUsage::Signing,
            SmimeChainUsage::Encryption => ChainUsage::Encryption,
        }
    }

    /// A platform over `mailcrane-smime`'s in-memory test keystore and validator, with switches
    /// to fail or misbehave, and a count of the calls that reach it.
    pub(crate) struct FakePlatformSmimeKeys {
        pub(crate) keys: TestKeyOps,
        validator: TestChainValidator,
        fail: Mutex<Option<SmimeKeysError>>,
        /// Fails `delete_key` for aliases containing this.
        refuse_delete: Mutex<Option<String>>,
        bad: Mutex<Bad>,
        /// Aliases whose key the platform has permanently invalidated: the entry stays (`has_key`
        /// is true), `key_usable`, `sign` and `decrypt_key_transport` fail with `Invalidated`.
        invalidated: Mutex<Vec<String>>,
        /// Fails `key_usable` alone, every other call answering.
        fail_usable: Mutex<Option<SmimeKeysError>>,
        pub(crate) calls: Mutex<Vec<&'static str>>,
    }

    impl FakePlatformSmimeKeys {
        pub(crate) fn new(roots: Vec<Vec<u8>>) -> Arc<Self> {
            Arc::new(Self {
                keys: TestKeyOps::new(),
                validator: TestChainValidator::new(roots),
                fail: Mutex::new(None),
                refuse_delete: Mutex::new(None),
                bad: Mutex::new(Bad::None),
                invalidated: Mutex::new(Vec::new()),
                fail_usable: Mutex::new(None),
                calls: Mutex::new(Vec::new()),
            })
        }

        pub(crate) fn fail_with(&self, err: Option<SmimeKeysError>) {
            *self.fail.lock().unwrap() = err;
        }

        pub(crate) fn refuse_delete(&self, containing: Option<&str>) {
            *self.refuse_delete.lock().unwrap() = containing.map(str::to_owned);
        }

        /// Invalidates the key under `alias` as the platform would (a keystore reset, a restored
        /// backup without the key material): the entry stays, the key can't be used. Deleting the
        /// alias clears it, so the same alias can be imported again.
        pub(crate) fn invalidate(&self, alias: &str) {
            self.invalidated.lock().unwrap().push(alias.to_owned());
        }

        pub(crate) fn fail_usable_with(&self, err: Option<SmimeKeysError>) {
            *self.fail_usable.lock().unwrap() = err;
        }

        fn is_invalidated(&self, alias: &str) -> bool {
            self.invalidated.lock().unwrap().iter().any(|a| a == alias)
        }

        fn misbehave(&self, bad: Bad) {
            *self.bad.lock().unwrap() = bad;
        }

        fn enter(&self, call: &'static str) -> Result<(), SmimeKeysError> {
            self.calls.lock().unwrap().push(call);
            match self.fail.lock().unwrap().clone() {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }

        fn bad(&self) -> Bad {
            *self.bad.lock().unwrap()
        }
    }

    impl PlatformSmimeKeys for FakePlatformSmimeKeys {
        fn import_private_key(
            &self,
            alias: String,
            algorithm: SmimeKeyAlgorithm,
            pkcs8: Vec<u8>,
            chain: Vec<Vec<u8>>,
        ) -> Result<(), SmimeKeysError> {
            self.enter("import_private_key")?;
            self.keys
                .import_private_key(&alias, core_algorithm(algorithm), &pkcs8, &chain)
                .map_err(platform_error)
        }

        fn delete_key(&self, alias: String) -> Result<(), SmimeKeysError> {
            self.enter("delete_key")?;
            if let Some(refused) = self.refuse_delete.lock().unwrap().as_deref() {
                if alias.contains(refused) {
                    return Err(SmimeKeysError::Failed {
                        reason: "KeyStoreException".to_owned(),
                    });
                }
            }
            self.keys.delete_key(&alias).map_err(platform_error)?;
            self.invalidated.lock().unwrap().retain(|a| *a != alias);
            Ok(())
        }

        fn aliases(&self) -> Result<Vec<String>, SmimeKeysError> {
            self.enter("aliases")?;
            let mut all = self.keys.aliases().map_err(platform_error)?;
            if self.bad() == Bad::ForeignAliases {
                all.push("mailcrane_secrets_v1".to_owned());
                all.push(format!("{ALIAS_PREFIX}{}", "9".repeat(MAX_ALIAS_LEN)));
            }
            Ok(all)
        }

        fn has_key(&self, alias: String) -> Result<bool, SmimeKeysError> {
            self.enter("has_key")?;
            Ok(self.keys.has_key(&alias))
        }

        fn key_usable(&self, alias: String) -> Result<bool, SmimeKeysError> {
            self.enter("key_usable")?;
            if let Some(err) = self.fail_usable.lock().unwrap().clone() {
                return Err(err);
            }
            if self.is_invalidated(&alias) {
                return Err(SmimeKeysError::Invalidated);
            }
            Ok(self.keys.has_key(&alias))
        }

        fn hardware_backed(&self, alias: String) -> bool {
            self.calls.lock().unwrap().push("hardware_backed");
            // The fake's "hardware" is any stored key, so the record shows the platform's answer.
            self.keys.has_key(&alias)
        }

        fn sign(
            &self,
            alias: String,
            algorithm: SmimeSignatureAlgorithm,
            digest: Vec<u8>,
        ) -> Result<Vec<u8>, SmimeKeysError> {
            self.enter("sign")?;
            if self.is_invalidated(&alias) {
                return Err(SmimeKeysError::Invalidated);
            }
            let mut signature = self
                .keys
                .sign(&alias, core_signature(algorithm), &digest)
                .map_err(platform_error)?;
            match self.bad() {
                Bad::EmptySignature => signature.clear(),
                Bad::HugeSignature => signature.resize(MAX_SIGNATURE_BYTES + 1, 0),
                _ => {}
            }
            Ok(signature)
        }

        fn decrypt_key_transport(
            &self,
            alias: String,
            padding: SmimeKeyTransport,
            wrapped: Vec<u8>,
        ) -> Result<Vec<u8>, SmimeKeysError> {
            self.enter("decrypt_key_transport")?;
            if self.is_invalidated(&alias) {
                return Err(SmimeKeysError::Invalidated);
            }
            match self.bad() {
                Bad::EmptyKey => return Ok(Vec::new()),
                Bad::HugeKey => return Ok(vec![0x5a; 1024 * 1024]),
                _ => {}
            }
            self.keys
                .decrypt_key_transport(&alias, core_transport(padding), &wrapped)
                .map(|k| k.to_vec())
                .map_err(|_| SmimeKeysError::Failed {
                    reason: "decrypt".to_owned(),
                })
        }

        fn certificate_chain(&self, alias: String) -> Result<Vec<Vec<u8>>, SmimeKeysError> {
            self.enter("certificate_chain")?;
            let mut chain = self
                .keys
                .certificate_chain(&alias)
                .map_err(platform_error)?;
            match self.bad() {
                Bad::EmptyChain => chain.clear(),
                Bad::LongChain => chain.resize(MAX_CERTS_PER_MESSAGE + 1, chain[0].clone()),
                Bad::HugeCertificate => chain.push(vec![0x30; MAX_CERT_BYTES + 1]),
                _ => {}
            }
            Ok(chain)
        }

        fn validate_chain(
            &self,
            chain: Vec<Vec<u8>>,
            at: i64,
            usage: SmimeChainUsage,
        ) -> SmimeChainStatus {
            self.calls.lock().unwrap().push("validate_chain");
            platform_status(self.validator.validate(&chain, at, core_usage(usage)))
        }
    }

    pub(crate) fn not_installed() -> ForeignSmimeKeys {
        ForeignSmimeKeys(None)
    }

    pub(crate) fn bridge(fake: &Arc<FakePlatformSmimeKeys>) -> ForeignSmimeKeys {
        ForeignSmimeKeys(Some(fake.clone()))
    }

    pub(crate) fn fixture(name: &str) -> Vec<u8> {
        let path = format!(
            "{}/../../../tests/fixtures/smime/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    const NOW: i64 = 1_800_000_000;
    const PASSWORD: &str = "fixture-password";
    const ALIAS: &str =
        "mailcrane-smime-1-00112233445566778899AABBCCDDEEFF00112233445566778899AABBCCDDEEFF";

    fn imported(fake: &Arc<FakePlatformSmimeKeys>, p12: &str) -> ForeignSmimeKeys {
        let keys = bridge(fake);
        let contents = mailcrane_smime::pkcs12::parse(&fixture(p12), PASSWORD).unwrap();
        keys.import_private_key(
            ALIAS,
            contents.key.algorithm(),
            contents.key.pkcs8_der(),
            std::slice::from_ref(&contents.leaf.der),
        )
        .unwrap();
        keys
    }

    #[test]
    fn nothing_installed_fails_and_never_reads_as_a_definitive_answer() {
        let slot: Slot = RwLock::new(None);
        let keys = read_from(&slot);
        let failed = |r: Result<_, KeyOpsError>| {
            assert!(
                matches!(
                    r,
                    Err(KeyOpsError::Failed {
                        reason: "no S/MIME keys installed"
                    })
                ),
                "{r:?}"
            );
        };
        failed(
            keys.sign(ALIAS, SignatureAlgorithm::RsaPkcs1Sha256, &[0; 32])
                .map(|_| ()),
        );
        failed(
            keys.decrypt_key_transport(ALIAS, KeyTransport::Pkcs1v15, &[0; 256])
                .map(|_| ()),
        );
        failed(keys.import_private_key(ALIAS, KeyAlgorithm::Rsa, b"pk", &[]));
        failed(keys.delete_key(ALIAS));
        failed(keys.aliases().map(|_| ()));
        assert!(!keys.has_key(ALIAS));
        assert!(!keys.hardware_backed(ALIAS));
        assert_eq!(
            keys.validate(&[fixture("alice.der")], NOW, ChainUsage::Signing),
            ChainStatus::Failed
        );

        // Installed, the same slot gives the platform's answers.
        let fake = FakePlatformSmimeKeys::new(Vec::new());
        install_into(&slot, fake.clone());
        assert_eq!(read_from(&slot).aliases(), Ok(Vec::new()));
        assert_eq!(*fake.calls.lock().unwrap(), ["aliases"]);
    }

    #[test]
    #[should_panic(expected = "never the global one")]
    fn the_global_slot_is_never_filled_by_a_test() {
        install_smime_keys(FakePlatformSmimeKeys::new(Vec::new()));
    }

    #[test]
    fn signatures_and_keys_pass_through() {
        for (p12, algorithm) in [
            ("alice-pbes2-aes.p12", SignatureAlgorithm::RsaPkcs1Sha256),
            ("alice-pbes2-aes.p12", SignatureAlgorithm::RsaPkcs1Sha384),
            ("alice-pbes2-aes.p12", SignatureAlgorithm::RsaPkcs1Sha512),
            ("carol-p256.p12", SignatureAlgorithm::EcdsaSha256),
            ("dave-p384.p12", SignatureAlgorithm::EcdsaSha384),
        ] {
            let fake = FakePlatformSmimeKeys::new(Vec::new());
            let keys = imported(&fake, p12);
            assert!(keys.has_key(ALIAS));
            assert!(keys.hardware_backed(ALIAS));
            assert_eq!(keys.aliases().unwrap(), [ALIAS]);
            let digest = vec![0x42; algorithm.digest_len()];
            let signature = keys.sign(ALIAS, algorithm, &digest).unwrap();
            assert!(!signature.is_empty(), "{p12} {algorithm:?}");
            // A wrong digest length never reaches the platform.
            let before = fake.calls.lock().unwrap().len();
            for len in [0, algorithm.digest_len() - 1, algorithm.digest_len() + 1] {
                assert_eq!(
                    keys.sign(ALIAS, algorithm, &vec![0; len]),
                    Err(KeyOpsError::Failed {
                        reason: "digest length"
                    })
                );
            }
            assert_eq!(fake.calls.lock().unwrap().len(), before);
            keys.delete_key(ALIAS).unwrap();
            assert!(!keys.has_key(ALIAS));
            assert_eq!(keys.aliases().unwrap(), Vec::<String>::new());
            assert_eq!(
                keys.sign(ALIAS, algorithm, &digest),
                Err(KeyOpsError::AliasMissing)
            );
        }
    }

    #[test]
    fn out_of_shape_results_are_refused() {
        let fake = FakePlatformSmimeKeys::new(Vec::new());
        let keys = imported(&fake, "alice-pbes2-aes.p12");
        let digest = [0x42; 32];
        for bad in [Bad::EmptySignature, Bad::HugeSignature] {
            fake.misbehave(bad);
            assert_eq!(
                keys.sign(ALIAS, SignatureAlgorithm::RsaPkcs1Sha256, &digest),
                Err(KeyOpsError::Failed {
                    reason: "bad sign result"
                }),
                "{bad:?}"
            );
        }
        for bad in [Bad::EmptyKey, Bad::HugeKey] {
            fake.misbehave(bad);
            assert_eq!(
                keys.decrypt_key_transport(ALIAS, KeyTransport::Pkcs1v15, &[1; 256])
                    .map(|k| k.len()),
                Err(DECRYPT_FAILED),
                "{bad:?}"
            );
        }
        fake.misbehave(Bad::ForeignAliases);
        assert_eq!(keys.aliases().unwrap(), [ALIAS]);
    }

    /// #2430: the chain stored at import comes back as the platform gives it, leaf first; a
    /// missing alias is `AliasMissing`; a platform error maps as the others do; and a chain out
    /// of shape is refused whole, never handed on.
    #[test]
    fn the_stored_chain_passes_through_and_out_of_shape_is_refused() {
        let fake = FakePlatformSmimeKeys::new(Vec::new());
        let keys = bridge(&fake);
        let contents = mailcrane_smime::pkcs12::parse(&fixture("chain/mia.p12"), PASSWORD).unwrap();
        let mut chain = vec![contents.leaf.der.clone()];
        chain.extend(contents.chain.iter().map(|c| c.der.clone()));
        assert_eq!(chain.len(), 3);
        keys.import_private_key(
            ALIAS,
            contents.key.algorithm(),
            contents.key.pkcs8_der(),
            &chain,
        )
        .unwrap();
        assert_eq!(keys.certificate_chain(ALIAS), Ok(chain));
        assert_eq!(
            keys.certificate_chain("mailcrane-smime-1-NONE"),
            Err(KeyOpsError::AliasMissing)
        );

        let bad = Err(KeyOpsError::Failed {
            reason: "bad certificate_chain result",
        });
        for b in [Bad::EmptyChain, Bad::LongChain, Bad::HugeCertificate] {
            fake.misbehave(b);
            assert_eq!(keys.certificate_chain(ALIAS), bad, "{b:?}");
        }
        fake.misbehave(Bad::None);

        fake.fail_with(Some(SmimeKeysError::Failed {
            reason: "keystore".to_owned(),
        }));
        assert_eq!(
            keys.certificate_chain(ALIAS),
            Err(KeyOpsError::Failed { reason: "keystore" })
        );
        fake.fail_with(None);
        assert_eq!(not_installed().certificate_chain(ALIAS), Err(NOT_INSTALLED));
        // Never the key: the chain read is one call, and no other.
        let calls = fake.calls.lock().unwrap();
        assert!(calls
            .iter()
            .all(|c| matches!(*c, "import_private_key" | "certificate_chain")));
    }

    #[test]
    fn a_decrypt_failure_is_one_code() {
        let fake = FakePlatformSmimeKeys::new(Vec::new());
        let keys = imported(&fake, "alice-pbes2-aes.p12");
        // Garbage, the wrong length, empty: the same error every time.
        for wrapped in [vec![0u8; 256], vec![1u8; 17], Vec::new()] {
            for padding in [
                KeyTransport::Pkcs1v15,
                KeyTransport::OaepSha1,
                KeyTransport::OaepSha256,
            ] {
                assert_eq!(
                    keys.decrypt_key_transport(ALIAS, padding, &wrapped)
                        .map(|k| k.len()),
                    Err(DECRYPT_FAILED)
                );
            }
        }
    }

    #[test]
    fn platform_errors_map_by_variant_and_known_codes_only() {
        let fake = FakePlatformSmimeKeys::new(Vec::new());
        let keys = bridge(&fake);
        for (from, to) in [
            (SmimeKeysError::AliasMissing, KeyOpsError::AliasMissing),
            (SmimeKeysError::Invalidated, KeyOpsError::Invalidated),
            (
                SmimeKeysError::AuthenticationRequired,
                KeyOpsError::AuthenticationRequired,
            ),
            (SmimeKeysError::Unsupported, KeyOpsError::Unsupported),
            (
                SmimeKeysError::Failed {
                    reason: "decrypt".to_owned(),
                },
                DECRYPT_FAILED,
            ),
            (
                SmimeKeysError::Failed {
                    reason: "MainThread".to_owned(),
                },
                KeyOpsError::Failed {
                    reason: "MainThread",
                },
            ),
            (
                // A code the adapter doesn't know never reaches core as text.
                SmimeKeysError::Failed {
                    reason: "secret-looking text 0123".to_owned(),
                },
                KeyOpsError::Failed { reason: "platform" },
            ),
            (
                SmimeKeysError::from(uniffi::UnexpectedUniFFICallbackError::new("boom")),
                KeyOpsError::Failed {
                    reason: "unexpected callback error",
                },
            ),
        ] {
            fake.fail_with(Some(from));
            assert_eq!(keys.delete_key(ALIAS), Err(to));
            assert_eq!(keys.aliases(), Err(to));
            // A failed lookup is an error for an import, and "no usable key" for everything else.
            assert_eq!(keys.key_present(ALIAS), Err(to));
            assert!(!keys.has_key(ALIAS));
            assert_eq!(
                keys.sign(ALIAS, SignatureAlgorithm::EcdsaSha256, &[0; 32]),
                Err(to)
            );
        }
    }

    /// #2452: `key_usable` is "can sign now", from the platform's `key_usable`, for choosing an
    /// own key; `has_key` and `key_present` stay "an entry, usable or not", from its `has_key`,
    /// so decrypt never runs the probe (#2469 review).
    #[test]
    fn key_usable_means_usable_and_has_key_means_stored() {
        for p12 in ["alice-pbes2-aes.p12", "carol-p256.p12"] {
            let fake = FakePlatformSmimeKeys::new(Vec::new());
            let keys = imported(&fake, p12);
            assert!(keys.has_key(ALIAS));
            assert_eq!(keys.key_usable(ALIAS), Ok(true));
            // Invalidated (an RSA and an EC key alike): the entry stays, the key is no key.
            fake.invalidate(ALIAS);
            assert_eq!(keys.key_present(ALIAS), Ok(true), "{p12}");
            assert_eq!(keys.key_usable(ALIAS), Ok(false), "{p12}");
            assert!(keys.has_key(ALIAS), "{p12}");
            assert_eq!(
                keys.sign(ALIAS, SignatureAlgorithm::EcdsaSha256, &[0; 32]),
                Err(KeyOpsError::Invalidated),
                "{p12}"
            );
            // Deleted, the alias is free and missing.
            keys.delete_key(ALIAS).unwrap();
            assert_eq!(keys.key_present(ALIAS), Ok(false));
            assert_eq!(keys.key_usable(ALIAS), Ok(false));
            assert!(!keys.has_key(ALIAS));
        }

        // What the platform's `key_usable` answers, and what core is told.
        let fake = FakePlatformSmimeKeys::new(Vec::new());
        let keys = imported(&fake, "alice-pbes2-aes.p12");
        for (err, usable) in [
            (SmimeKeysError::Invalidated, Ok(false)),
            (SmimeKeysError::AliasMissing, Ok(false)),
            (
                SmimeKeysError::Failed {
                    reason: "keystore".to_owned(),
                },
                Err(KeyOpsError::Failed { reason: "keystore" }),
            ),
            (
                SmimeKeysError::AuthenticationRequired,
                Err(KeyOpsError::AuthenticationRequired),
            ),
            (SmimeKeysError::Unsupported, Err(KeyOpsError::Unsupported)),
        ] {
            // The platform's `has_key` answers yes and `key_usable` fails: not usable, no
            // crash, and the stored answer is untouched.
            fake.fail_usable_with(Some(err.clone()));
            assert_eq!(keys.key_present(ALIAS), Ok(true), "{err:?}");
            assert_eq!(keys.key_usable(ALIAS), usable, "{err:?}");
            assert!(keys.has_key(ALIAS), "{err:?}");
        }
        fake.fail_usable_with(None);
        let asked = |fake: &FakePlatformSmimeKeys| {
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| **c == "key_usable")
                .count()
        };
        // `has_key` never runs the probe.
        let before = asked(&fake);
        assert!(keys.has_key(ALIAS));
        assert_eq!(asked(&fake), before);
        // Asked every time, never cached: an invalidation between two calls is seen.
        assert_eq!(keys.key_usable(ALIAS), Ok(true));
        fake.invalidate(ALIAS);
        assert_eq!(keys.key_usable(ALIAS), Ok(false));
        assert_eq!(asked(&fake), before + 2);
        // Nothing installed: false, as before.
        assert!(!not_installed().has_key(ALIAS));
        assert_eq!(not_installed().key_usable(ALIAS), Err(NOT_INSTALLED));
    }

    #[test]
    fn validation_passes_the_platform_verdict_through() {
        let fake = FakePlatformSmimeKeys::new(vec![fixture("ca.der")]);
        let keys = bridge(&fake);
        let alice = fixture("alice.der");
        let info = mailcrane_smime::parse_certificate(&alice).unwrap();
        assert_eq!(
            keys.validate(
                std::slice::from_ref(&alice),
                NOW.min(info.not_after - 1),
                ChainUsage::Signing
            ),
            ChainStatus::Trusted
        );
        assert_eq!(
            keys.validate(
                std::slice::from_ref(&alice),
                info.not_after + 1,
                ChainUsage::Signing
            ),
            ChainStatus::Expired
        );
        assert_eq!(
            keys.validate(&[alice], info.not_before - 1, ChainUsage::Signing),
            ChainStatus::NotYetValid
        );
        assert_eq!(
            keys.validate(&[b"garbage".to_vec()], NOW, ChainUsage::Signing),
            ChainStatus::Failed
        );
        let untrusting = bridge(&FakePlatformSmimeKeys::new(Vec::new()));
        assert_eq!(
            untrusting.validate(&[fixture("alice.der")], NOW, ChainUsage::Signing),
            ChainStatus::Untrusted
        );
    }

    #[test]
    fn a_p12_import_through_core_reaches_the_platform_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = mailcrane_store::Store::open(dir.path().join("m.db")).unwrap();
        let account = store
            .insert_account(&crate::smime_certs::tests::new_account("alice@example.org"))
            .unwrap();
        let fake = FakePlatformSmimeKeys::new(Vec::new());
        let keys = bridge(&fake);
        let info = mailcrane_core::smime::import_pkcs12(
            &store,
            &keys,
            account,
            &fixture("alice-pbes2-aes.p12"),
            PASSWORD,
            NOW,
        )
        .unwrap();
        let alias = mailcrane_core::smime::key_alias(account, &info.fingerprint);
        assert_eq!(keys.aliases().unwrap(), std::slice::from_ref(&alias));
        assert_eq!(
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| **c == "import_private_key")
                .count(),
            1
        );
        assert!(mailcrane_core::smime::delete_certificate(
            &store,
            &keys,
            account,
            &info.fingerprint
        )
        .unwrap());
        assert!(!keys.has_key(&alias));
    }
}
