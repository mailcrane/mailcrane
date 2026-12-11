//! The platform's wrapping keys (ADR 0010), implemented by the app and handed to the core at
//! start-up: the bridge from the Android Keystore to core's [`KeyWrap`] (#1425).
//!
//! The app implements [`PlatformKeyWrap`] (`GuardedKeyWrap` over a Keystore-backed `WrapKeys`,
//! #675) and calls [`install_key_wrap`]. The core reaches it only through [`key_wrap`], which adapts
//! it to [`KeyWrap`] and checks what it returns, so a buggy implementation gives an error, never a
//! stored blob that can't be unwrapped or a wrong-length secret.
//!
//! Errors never carry a secret: [`KeyWrapError`] holds a variant and, for `Failed`, a short code
//! (on Android the exception's class name, never its message). An exception the app didn't map
//! becomes `Failed { reason: "unexpected callback error" }`, and its text is dropped.
//!
//! # Memory, honestly
//!
//! The unwrapped bytes the core keeps are in [`Zeroizing`], zeroed on drop: the `Vec<u8>` the
//! `unwrap` callback returns is moved into it straight away, and `wrap`'s plaintext argument is
//! built once. Two kinds of copy are **not** zeroed by the core: UniFFI's transit buffers (the
//! serialised arguments and return values that cross the FFI, owned and freed by UniFFI), and the
//! Kotlin `ByteArray` that `unwrap` returns, which the JVM frees when it pleases. `GuardedKeyWrap`
//! wipes the `wrap` input array it receives. This matches the note on `ForeignSecretStore` and
//! ADR 0010's "Memory, honestly".

use std::fmt;
use std::sync::{Arc, RwLock};

use mailcrane_core::secret_at_rest::{KeyState, KeyWrap, WrapError, WrapPolicy, Wrapped};
use zeroize::Zeroizing;

/// An AES-GCM nonce: 96 bits.
const NONCE_LEN: usize = 12;
/// An AES-GCM tag: 128 bits.
const TAG_LEN: usize = 16;

/// Which platform key wraps a secret, as core's [`WrapPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KeyWrapPolicy {
    /// Usable whenever the device is unlocked once (background-safe).
    Plain,
    /// Needs the screen lock within a validity window ("Require screen lock to decrypt").
    ScreenLock,
}

impl From<WrapPolicy> for KeyWrapPolicy {
    fn from(policy: WrapPolicy) -> Self {
        match policy {
            WrapPolicy::Plain => Self::Plain,
            WrapPolicy::ScreenLock => Self::ScreenLock,
        }
    }
}

/// Whether a policy's platform key exists, as core's [`KeyState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum KeyWrapState {
    /// It exists and can be used.
    Present,
    /// It doesn't exist (never made, or gone). Only a definitive answer from the platform: a lookup
    /// that failed is an error, never `Missing`.
    Missing,
}

impl From<KeyWrapState> for KeyState {
    fn from(state: KeyWrapState) -> Self {
        match state {
            KeyWrapState::Present => Self::Present,
            KeyWrapState::Missing => Self::Missing,
        }
    }
}

/// A wrapped secret: the nonce the platform chose, and the ciphertext with its tag.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct WrappedSecret {
    /// The AES-GCM nonce (12 bytes).
    pub nonce: Vec<u8>,
    /// The ciphertext followed by its 16-byte authentication tag.
    pub ciphertext: Vec<u8>,
}

impl fmt::Debug for WrappedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WrappedSecret")
            .field("nonce_len", &self.nonce.len())
            .field("ciphertext_len", &self.ciphertext.len())
            .finish()
    }
}

/// Why the platform couldn't wrap or unwrap, as core's [`WrapError`]. No variant carries secret
/// material.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum KeyWrapError {
    /// The platform key is gone or permanently invalidated (a device transfer, the screen lock
    /// removed), or missing while blobs wrapped by it exist. What it wrapped can't be recovered.
    /// Only for a definitive answer: never for a key store that can't be reached right now.
    #[error("the wrapping key is gone or invalidated")]
    Invalidated,
    /// The key needs the user's screen lock first. The caller prompts and retries; the callback
    /// never shows UI.
    #[error("the screen lock is needed first")]
    AuthenticationRequired,
    /// The blob doesn't unwrap with this key, AAD and nonce (tampered, or copied from elsewhere).
    #[error("the wrapped secret doesn't match")]
    Mismatch,
    /// Any other platform failure, transient ones included; `reason` is a short code (an exception's
    /// class name), never a secret or an exception's message.
    #[error("wrapping failed: {reason}")]
    Failed {
        /// What went wrong, without any secret.
        reason: String,
    },
}

impl KeyWrapError {
    /// The variant's name, the only part of an error the adapter may log.
    fn variant(&self) -> &'static str {
        match self {
            Self::Invalidated => "Invalidated",
            Self::AuthenticationRequired => "AuthenticationRequired",
            Self::Mismatch => "Mismatch",
            Self::Failed { .. } => "Failed",
        }
    }
}

impl From<uniffi::UnexpectedUniFFICallbackError> for KeyWrapError {
    /// The error's text is the app exception's own message, which may hold anything (a secret
    /// included), so it's dropped.
    fn from(_: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Failed {
            reason: "unexpected callback error".to_owned(),
        }
    }
}

impl From<KeyWrapError> for WrapError {
    fn from(err: KeyWrapError) -> Self {
        match err {
            KeyWrapError::Invalidated => Self::Invalidated,
            KeyWrapError::AuthenticationRequired => Self::AuthenticationRequired,
            KeyWrapError::Mismatch => Self::Mismatch,
            KeyWrapError::Failed { reason } => Self::Failed { reason },
        }
    }
}

/// The platform's wrapping keys: AES-256-GCM, one non-extractable key per [`KeyWrapPolicy`],
/// implemented in Kotlin over the Android Keystore (#675). Mirrors core's [`KeyWrap`].
///
/// Every method is called off the main thread; it may block (the Keystore, StrongBox); it must be
/// thread-safe (the core may call it from several threads at once); and it never logs a key, a
/// plaintext, an AAD or a nonce. It never shows UI: [`KeyWrapError::AuthenticationRequired`] goes
/// back to the caller, which prompts for the screen lock and retries (#529).
///
/// An FFI entry point that unwraps through it runs the call inside `tokio::task::spawn_blocking`,
/// or is a sync export that Kotlin calls on `Dispatchers.IO`. It never runs it on an async worker
/// or the main thread.
#[uniffi::export(with_foreign)]
pub trait PlatformKeyWrap: Send + Sync {
    /// Whether the policy's key exists. A key that exists but is permanently invalidated is
    /// `Err(Invalidated)`. A lookup that fails (the key store can't be reached) is an error, never
    /// `Missing`.
    fn key_state(&self, policy: KeyWrapPolicy) -> Result<KeyWrapState, KeyWrapError>;

    /// Makes the policy's key if it doesn't exist. Atomic: two calls at once make one key, and a key
    /// that already exists is left as it is.
    fn create_key(&self, policy: KeyWrapPolicy) -> Result<(), KeyWrapError>;

    /// Deletes the policy's key, whether it's usable, invalidated or missing (a missing key is
    /// `Ok`). Whatever it wrapped can never be unwrapped again.
    fn delete_key(&self, policy: KeyWrapPolicy) -> Result<(), KeyWrapError>;

    /// Encrypts `plaintext` with the policy's key and `aad`; the platform picks a fresh random
    /// 12-byte nonce. A missing key is `Err(Invalidated)`: this never makes one.
    fn wrap(
        &self,
        policy: KeyWrapPolicy,
        aad: Vec<u8>,
        plaintext: Vec<u8>,
    ) -> Result<WrappedSecret, KeyWrapError>;

    /// Decrypts a blob made by `wrap` with the same policy and `aad`. A missing key is
    /// `Err(Invalidated)`; a wrong AAD, nonce or ciphertext is `Err(Mismatch)`.
    fn unwrap(
        &self,
        policy: KeyWrapPolicy,
        aad: Vec<u8>,
        nonce: Vec<u8>,
        ciphertext: Vec<u8>,
    ) -> Result<Vec<u8>, KeyWrapError>;
}

/// Adapts the app's [`PlatformKeyWrap`] to core's [`KeyWrap`], checking what it returns.
struct ForeignKeyWrap(Arc<dyn PlatformKeyWrap>);

impl fmt::Debug for ForeignKeyWrap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ForeignKeyWrap").finish_non_exhaustive()
    }
}

/// Maps a platform error, logging only the call, the policy and the variant.
fn mapped(call: &'static str, policy: WrapPolicy, err: KeyWrapError) -> WrapError {
    tracing::debug!(
        call,
        ?policy,
        error = err.variant(),
        "platform key wrap failed"
    );
    err.into()
}

fn bad_result(reason: &str) -> WrapError {
    WrapError::Failed {
        reason: reason.to_owned(),
    }
}

impl KeyWrap for ForeignKeyWrap {
    fn key_state(&self, policy: WrapPolicy) -> Result<KeyState, WrapError> {
        self.0
            .key_state(policy.into())
            .map(KeyState::from)
            .map_err(|e| mapped("key_state", policy, e))
    }

    fn create_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.0
            .create_key(policy.into())
            .map_err(|e| mapped("create_key", policy, e))
    }

    fn delete_key(&self, policy: WrapPolicy) -> Result<(), WrapError> {
        self.0
            .delete_key(policy.into())
            .map_err(|e| mapped("delete_key", policy, e))
    }

    fn wrap(&self, policy: WrapPolicy, aad: &[u8], plaintext: &[u8]) -> Result<Wrapped, WrapError> {
        // The one copy of the plaintext the adapter makes: UniFFI takes it and frees it unzeroed
        // (see the module doc).
        let out = self
            .0
            .wrap(policy.into(), aad.to_vec(), plaintext.to_vec())
            .map_err(|e| mapped("wrap", policy, e))?;
        // AES-GCM: a 12-byte nonce, and the ciphertext is the plaintext's length plus the tag. Anything
        // else would be stored and never unwrap (or not be encrypted at all), so nothing is returned.
        let expected = plaintext.len().checked_add(TAG_LEN);
        if out.nonce.len() != NONCE_LEN
            || out.ciphertext.len() < TAG_LEN
            || Some(out.ciphertext.len()) != expected
        {
            tracing::debug!(
                call = "wrap",
                ?policy,
                "platform key wrap gave a bad result"
            );
            return Err(bad_result("bad wrap result"));
        }
        Ok(Wrapped {
            nonce: out.nonce,
            ciphertext: out.ciphertext,
        })
    }

    fn unwrap(
        &self,
        policy: WrapPolicy,
        aad: &[u8],
        nonce: &[u8],
        ciphertext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, WrapError> {
        // Moved straight into `Zeroizing`, never copied first.
        let plaintext = Zeroizing::new(
            self.0
                .unwrap(
                    policy.into(),
                    aad.to_vec(),
                    nonce.to_vec(),
                    ciphertext.to_vec(),
                )
                .map_err(|e| mapped("unwrap", policy, e))?,
        );
        if Some(plaintext.len()) != ciphertext.len().checked_sub(TAG_LEN) {
            tracing::debug!(
                call = "unwrap",
                ?policy,
                "platform key wrap gave a bad result"
            );
            // `plaintext` is zeroed as it drops here, before the error is returned.
            drop(plaintext);
            return Err(bad_result("bad unwrap result"));
        }
        Ok(plaintext)
    }
}

type Slot = RwLock<Option<Arc<dyn KeyWrap>>>;

static KEY_WRAP: Slot = RwLock::new(None);

fn install_into(slot: &Slot, key_wrap: Arc<dyn PlatformKeyWrap>) {
    let adapted: Arc<dyn KeyWrap> = Arc::new(ForeignKeyWrap(key_wrap));
    match slot.write() {
        Ok(mut slot) => *slot = Some(adapted),
        // A poisoned lock only means another thread panicked while holding it; the slot itself is
        // still a valid Option, so replace it.
        Err(poisoned) => *poisoned.into_inner() = Some(adapted),
    }
}

fn read_from(slot: &Slot) -> Result<Arc<dyn KeyWrap>, WrapError> {
    let slot = match slot.read() {
        Ok(slot) => slot,
        Err(poisoned) => poisoned.into_inner(),
    };
    // Not installed yet (a decrypt raced app start-up) is a transient failure, never a missing
    // key: `remove_unusable_secret_keys` permanently clears secrets on `Missing` or `Invalidated`.
    slot.clone()
        .ok_or_else(|| bad_result("no key wrap installed"))
}

/// Give the core the app's wrapping keys. Call once at start-up, before any OpenPGP secret key is
/// used. Calling it again replaces the first.
#[uniffi::export]
pub fn install_key_wrap(key_wrap: Arc<dyn PlatformKeyWrap>) {
    // Tests read the global slot as empty (the FFI's sends, drafts and reads run without a key
    // wrap), so a test that filled it would change them all under each other (#1927). Tests use
    // `install_into` on a slot of their own; this makes the rule fail loudly (#1995 review).
    #[cfg(test)]
    {
        drop(key_wrap);
        panic!(
            "tests install a key wrap with install_into on their own slot, never the global one"
        );
    }
    #[cfg(not(test))]
    install_into(&KEY_WRAP, key_wrap);
}

/// The wrapping keys the app installed, for the rest of the FFI. `Failed { reason: "no key wrap
/// installed" }` before [`install_key_wrap`], never a missing key.
///
/// Its calls may block, so an FFI entry point that unwraps runs them inside
/// `tokio::task::spawn_blocking`, or is a sync export that Kotlin calls on `Dispatchers.IO`; never
/// on an async worker or the main thread.
pub(crate) fn key_wrap() -> Result<Arc<dyn KeyWrap>, WrapError> {
    read_from(&KEY_WRAP)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use std::sync::Mutex;

    use mailcrane_core::pgp::{self, CannotDecrypt, Encryption, PgpError, Signature};
    use mailcrane_core::secret_at_rest::{unwrap_secret, wrap_secret};
    use mailcrane_store::Store;
    use mailcrane_testkit::MemoryKeyWrap;

    const NOW: i64 = 1_800_000_000;
    const FROM: &str = "alice@example.org";
    const MARKER: &str = "PLAINTEXT-MARKER";
    const POLICIES: [WrapPolicy; 2] = [WrapPolicy::Plain, WrapPolicy::ScreenLock];

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!(
            "{}/../../../tests/fixtures/pgp/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    fn core_policy(policy: KeyWrapPolicy) -> WrapPolicy {
        match policy {
            KeyWrapPolicy::Plain => WrapPolicy::Plain,
            KeyWrapPolicy::ScreenLock => WrapPolicy::ScreenLock,
        }
    }

    fn platform_error(err: WrapError) -> KeyWrapError {
        match err {
            WrapError::Invalidated => KeyWrapError::Invalidated,
            WrapError::AuthenticationRequired => KeyWrapError::AuthenticationRequired,
            WrapError::Mismatch => KeyWrapError::Mismatch,
            WrapError::Failed { reason } => KeyWrapError::Failed { reason },
        }
    }

    /// What the fake gets wrong on purpose.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Bad {
        None,
        ShortNonce,
        ShortCiphertext,
        LongPlaintext,
        ShortPlaintext,
    }

    /// A platform over `MemoryKeyWrap` (an independent AES-256-GCM), with switches to fail.
    struct FakePlatformKeyWrap {
        memory: MemoryKeyWrap,
        /// Returned from every call while set.
        fail: Mutex<Option<KeyWrapError>>,
        bad: Mutex<Bad>,
    }

    impl FakePlatformKeyWrap {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                memory: MemoryKeyWrap::new(),
                fail: Mutex::new(None),
                bad: Mutex::new(Bad::None),
            })
        }

        fn fail_with(&self, err: Option<KeyWrapError>) {
            *self.fail.lock().unwrap() = err;
        }

        fn misbehave(&self, bad: Bad) {
            *self.bad.lock().unwrap() = bad;
        }

        fn check(&self) -> Result<(), KeyWrapError> {
            match self.fail.lock().unwrap().clone() {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }
    }

    impl PlatformKeyWrap for FakePlatformKeyWrap {
        fn key_state(&self, policy: KeyWrapPolicy) -> Result<KeyWrapState, KeyWrapError> {
            self.check()?;
            match self.memory.key_state(core_policy(policy)) {
                Ok(KeyState::Present) => Ok(KeyWrapState::Present),
                Ok(KeyState::Missing) => Ok(KeyWrapState::Missing),
                Err(e) => Err(platform_error(e)),
            }
        }

        fn create_key(&self, policy: KeyWrapPolicy) -> Result<(), KeyWrapError> {
            self.check()?;
            self.memory
                .create_key(core_policy(policy))
                .map_err(platform_error)
        }

        fn delete_key(&self, policy: KeyWrapPolicy) -> Result<(), KeyWrapError> {
            self.check()?;
            self.memory
                .delete_key(core_policy(policy))
                .map_err(platform_error)
        }

        fn wrap(
            &self,
            policy: KeyWrapPolicy,
            aad: Vec<u8>,
            plaintext: Vec<u8>,
        ) -> Result<WrappedSecret, KeyWrapError> {
            self.check()?;
            let w = self
                .memory
                .wrap(core_policy(policy), &aad, &plaintext)
                .map_err(platform_error)?;
            let mut out = WrappedSecret {
                nonce: w.nonce,
                ciphertext: w.ciphertext,
            };
            match *self.bad.lock().unwrap() {
                Bad::ShortNonce => out.nonce.truncate(11),
                Bad::ShortCiphertext => out.ciphertext.truncate(15),
                _ => {}
            }
            Ok(out)
        }

        fn unwrap(
            &self,
            policy: KeyWrapPolicy,
            aad: Vec<u8>,
            nonce: Vec<u8>,
            ciphertext: Vec<u8>,
        ) -> Result<Vec<u8>, KeyWrapError> {
            self.check()?;
            let plain = self
                .memory
                .unwrap(core_policy(policy), &aad, &nonce, &ciphertext)
                .map_err(platform_error)?;
            let mut plain = plain.to_vec();
            match *self.bad.lock().unwrap() {
                Bad::LongPlaintext => plain.push(0),
                Bad::ShortPlaintext => {
                    plain.pop();
                }
                _ => {}
            }
            Ok(plain)
        }
    }

    fn bridge(fake: &Arc<FakePlatformKeyWrap>) -> ForeignKeyWrap {
        ForeignKeyWrap(fake.clone())
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().join("m.db")).unwrap();
        (dir, store)
    }

    fn has_secret(store: &Store) -> bool {
        pgp::list(store).unwrap().iter().any(|k| k.has_secret)
    }

    #[test]
    fn round_trips_through_the_bridge() {
        let fake = FakePlatformKeyWrap::new();
        let kw = bridge(&fake);
        for policy in POLICIES {
            let secret = b"a secret key".to_vec();
            let w = wrap_secret(&kw, policy, "mailcrane/test", b"id", &secret, false).unwrap();
            assert_eq!(w.nonce.len(), 12);
            assert_eq!(w.ciphertext.len(), secret.len() + 16);
            let back = unwrap_secret(&kw, policy, "mailcrane/test", b"id", &w).unwrap();
            assert_eq!(back.as_slice(), secret.as_slice());

            // An empty plaintext, 64 KiB, an empty AAD, and an AAD with 0x00 and 0xFF.
            for (aad, plaintext) in [
                (&b"aad"[..], Vec::new()),
                (&b"aad"[..], vec![0x5a; 64 * 1024]),
                (&b""[..], b"x".to_vec()),
                (&b"\x00\xff\x00"[..], b"y".to_vec()),
            ] {
                let w = kw.wrap(policy, aad, &plaintext).unwrap();
                assert_eq!(w.ciphertext.len(), plaintext.len() + 16);
                let back = kw.unwrap(policy, aad, &w.nonce, &w.ciphertext).unwrap();
                assert_eq!(back.as_slice(), plaintext.as_slice());
            }

            // One flipped bit anywhere, or another nonce length: never plaintext.
            let w = kw.wrap(policy, b"aad", b"secret").unwrap();
            let mut bad_aad = b"aad".to_vec();
            bad_aad[0] ^= 1;
            assert_eq!(
                kw.unwrap(policy, &bad_aad, &w.nonce, &w.ciphertext),
                Err(WrapError::Mismatch)
            );
            for i in 0..w.nonce.len() {
                let mut nonce = w.nonce.clone();
                nonce[i] ^= 0x80;
                assert_eq!(
                    kw.unwrap(policy, b"aad", &nonce, &w.ciphertext),
                    Err(WrapError::Mismatch)
                );
            }
            for i in 0..w.ciphertext.len() {
                let mut ct = w.ciphertext.clone();
                ct[i] ^= 1;
                assert_eq!(
                    kw.unwrap(policy, b"aad", &w.nonce, &ct),
                    Err(WrapError::Mismatch)
                );
            }
            for len in [0, 11, 13, 1000] {
                assert_eq!(
                    kw.unwrap(policy, b"aad", &vec![0; len], &w.ciphertext),
                    Err(WrapError::Mismatch)
                );
            }
            for len in [0, 15] {
                assert!(kw
                    .unwrap(policy, b"aad", &w.nonce, &w.ciphertext[..len])
                    .is_err());
            }
        }

        // A blob wrapped under Plain doesn't unwrap under ScreenLock.
        let w = kw.wrap(WrapPolicy::Plain, b"aad", b"secret").unwrap();
        assert!(matches!(
            kw.unwrap(WrapPolicy::ScreenLock, b"aad", &w.nonce, &w.ciphertext),
            Err(WrapError::Mismatch | WrapError::Invalidated)
        ));

        // OpenPGP keys through the bridge.
        let (_dir, store) = store();
        let fpr = pgp::generate(
            &store,
            &kw,
            "Ann <ann@example.org>",
            None,
            WrapPolicy::ScreenLock,
            NOW,
        )
        .unwrap();
        assert_eq!(
            pgp::secret_key(&store, &kw, &fpr)
                .unwrap()
                .info()
                .fingerprint,
            fpr
        );

        // alice's key imported through the bridge decrypts GnuPG's message byte for byte.
        pgp::import(
            &store,
            &kw,
            &fixture("alice.sec.asc"),
            None,
            None,
            WrapPolicy::Plain,
            NOW,
        )
        .unwrap();
        let opened = pgp::open_stored(&store, &kw, &fixture("encrypted.eml"), FROM)
            .unwrap()
            .unwrap();
        assert_eq!(opened.status.encryption, Encryption::Decrypted);
        assert!(
            opened.content.unwrap().bytes.as_slice() == fixture("encrypted.inner.eml").as_slice()
        );
    }

    #[test]
    fn eight_threads_wrap_and_unwrap_at_once() {
        let fake = FakePlatformKeyWrap::new();
        let kw = Arc::new(bridge(&fake));
        kw.create_key(WrapPolicy::Plain).unwrap();
        let threads: Vec<_> = (0..8u8)
            .map(|i| {
                let kw = kw.clone();
                std::thread::spawn(move || {
                    for j in 0..20u8 {
                        let secret = vec![i, j, 7];
                        let w = kw.wrap(WrapPolicy::Plain, &[i], &secret).unwrap();
                        let back = kw.unwrap(WrapPolicy::Plain, &[i], &w.nonce, &w.ciphertext);
                        assert_eq!(back.unwrap().as_slice(), secret.as_slice());
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(fake.memory.creates(), 1);
    }

    #[test]
    fn errors_map_one_to_one() {
        let fake = FakePlatformKeyWrap::new();
        let kw = bridge(&fake);
        kw.create_key(WrapPolicy::Plain).unwrap();
        let w = kw.wrap(WrapPolicy::Plain, b"a", b"s").unwrap();
        let unexpected = KeyWrapError::from(uniffi::UnexpectedUniFFICallbackError::new(MARKER));
        let failed = || WrapError::Failed {
            reason: "unexpected callback error".to_owned(),
        };
        let table = [
            (KeyWrapError::Invalidated, WrapError::Invalidated),
            (
                KeyWrapError::AuthenticationRequired,
                WrapError::AuthenticationRequired,
            ),
            (KeyWrapError::Mismatch, WrapError::Mismatch),
            (
                KeyWrapError::Failed {
                    reason: "KeyStoreException".to_owned(),
                },
                WrapError::Failed {
                    reason: "KeyStoreException".to_owned(),
                },
            ),
            (unexpected.clone(), failed()),
        ];
        for (platform, core) in table {
            assert_eq!(WrapError::from(platform.clone()), core);
            fake.fail_with(Some(platform));
            for policy in POLICIES {
                assert_eq!(kw.key_state(policy), Err(core.clone()));
                assert_eq!(kw.create_key(policy), Err(core.clone()));
                assert_eq!(kw.delete_key(policy), Err(core.clone()));
                assert_eq!(kw.wrap(policy, b"a", b"s"), Err(core.clone()));
                assert_eq!(
                    kw.unwrap(policy, b"a", &w.nonce, &w.ciphertext),
                    Err(core.clone())
                );
            }
        }
        fake.fail_with(None);

        // The app exception's text goes nowhere.
        assert_eq!(
            unexpected,
            KeyWrapError::Failed {
                reason: "unexpected callback error".to_owned()
            }
        );
        let core = WrapError::from(unexpected.clone());
        for printed in [
            format!("{unexpected}"),
            format!("{unexpected:?}"),
            format!("{core}"),
            format!("{core:?}"),
        ] {
            assert!(!printed.contains(MARKER), "{printed}");
        }

        // States.
        assert_eq!(KeyState::from(KeyWrapState::Present), KeyState::Present);
        assert_eq!(KeyState::from(KeyWrapState::Missing), KeyState::Missing);
        assert_eq!(kw.key_state(WrapPolicy::Plain), Ok(KeyState::Present));
        assert_eq!(kw.key_state(WrapPolicy::ScreenLock), Ok(KeyState::Missing));
        for policy in POLICIES {
            assert_eq!(core_policy(KeyWrapPolicy::from(policy)), policy);
        }
    }

    /// On a slot of its own, the same code `install_key_wrap` and `key_wrap` run on the global
    /// one: no test writes the global slot, so tests that read it never see another test's fake
    /// (#1927). Reading the global one is safe for the same reason.
    #[test]
    fn not_installed_is_failed_not_missing() {
        assert_eq!(
            key_wrap().err(),
            Some(WrapError::Failed {
                reason: "no key wrap installed".to_owned(),
            })
        );
        let slot: Slot = RwLock::new(None);
        assert_eq!(
            read_from(&slot).err(),
            Some(WrapError::Failed {
                reason: "no key wrap installed".to_owned(),
            })
        );

        // Installed, it's used; a second install replaces the first.
        let first = FakePlatformKeyWrap::new();
        install_into(&slot, first.clone());
        read_from(&slot)
            .unwrap()
            .create_key(WrapPolicy::Plain)
            .unwrap();
        assert_eq!(first.memory.creates(), 1);
        let second = FakePlatformKeyWrap::new();
        install_into(&slot, second.clone());
        assert_eq!(
            read_from(&slot).unwrap().key_state(WrapPolicy::Plain),
            Ok(KeyState::Missing)
        );
        read_from(&slot)
            .unwrap()
            .create_key(WrapPolicy::Plain)
            .unwrap();
        assert_eq!((first.memory.creates(), second.memory.creates()), (1, 1));

        // A transient answer from the platform clears no secret key.
        let (_dir, store) = store();
        let kw = bridge(&second);
        pgp::generate(
            &store,
            &kw,
            "Bea <bea@example.org>",
            None,
            WrapPolicy::Plain,
            NOW,
        )
        .unwrap();
        for err in [
            KeyWrapError::Failed {
                reason: "KeyStoreException".to_owned(),
            },
            KeyWrapError::AuthenticationRequired,
        ] {
            second.fail_with(Some(err));
            assert_eq!(pgp::remove_unusable_secret_keys(&store, &kw).unwrap(), 0);
        }
        second.fail_with(None);
        assert!(has_secret(&store));
    }

    #[test]
    fn bad_platform_results_are_refused() {
        let fake = FakePlatformKeyWrap::new();
        let kw = bridge(&fake);
        kw.create_key(WrapPolicy::Plain).unwrap();
        let bad_wrap = Err(WrapError::Failed {
            reason: "bad wrap result".to_owned(),
        });
        for bad in [Bad::ShortNonce, Bad::ShortCiphertext] {
            fake.misbehave(bad);
            assert_eq!(kw.wrap(WrapPolicy::Plain, b"a", b""), bad_wrap);
            assert_eq!(kw.wrap(WrapPolicy::Plain, b"a", b"secret"), bad_wrap);
            // Nothing is stored.
            let (_dir, store) = store();
            assert!(matches!(
                pgp::generate(
                    &store,
                    &kw,
                    "Cy <cy@example.org>",
                    None,
                    WrapPolicy::Plain,
                    NOW
                ),
                Err(PgpError::Platform)
            ));
            assert!(pgp::list(&store).unwrap().is_empty());
        }
        fake.misbehave(Bad::None);
        let w = kw.wrap(WrapPolicy::Plain, b"a", b"secret").unwrap();
        for bad in [Bad::LongPlaintext, Bad::ShortPlaintext] {
            fake.misbehave(bad);
            assert_eq!(
                kw.unwrap(WrapPolicy::Plain, b"a", &w.nonce, &w.ciphertext),
                Err(WrapError::Failed {
                    reason: "bad unwrap result".to_owned()
                })
            );
        }
    }

    #[test]
    fn invalidated_key_end_to_end() {
        let alice = "7C6021C9856002955781935A0392472B7828E123";
        // The ScreenLock key invalidated (screen lock removed), and the Plain key lost (a data
        // clear or device transfer: the alias is missing while rows exist).
        for (policy, lose) in [
            (
                WrapPolicy::ScreenLock,
                (|m: &MemoryKeyWrap, p| m.invalidate(p)) as fn(&MemoryKeyWrap, WrapPolicy),
            ),
            (WrapPolicy::Plain, |m: &MemoryKeyWrap, p| m.remove_key(p)),
        ] {
            let fake = FakePlatformKeyWrap::new();
            let kw = bridge(&fake);
            let (_dir, store) = store();
            pgp::import(
                &store,
                &kw,
                &fixture("alice.sec.asc"),
                None,
                None,
                policy,
                NOW,
            )
            .unwrap();
            lose(&fake.memory, policy);

            assert!(matches!(
                pgp::secret_key(&store, &kw, alice),
                Err(PgpError::KeysUnavailable)
            ));
            let opened = pgp::open_stored(&store, &kw, &fixture("encrypted.eml"), FROM)
                .unwrap()
                .unwrap();
            assert_eq!(
                opened.status.encryption,
                Encryption::CannotDecrypt(CannotDecrypt::KeysUnavailable)
            );
            assert!(opened.content.is_none());
            let opened = pgp::open_stored(&store, &kw, &fixture("signed.eml"), FROM)
                .unwrap()
                .unwrap();
            assert!(matches!(opened.status.signature, Signature::Valid { .. }));

            // Nothing was cleared on the way; clearing happens only when asked.
            assert!(has_secret(&store));
            assert_eq!(pgp::remove_unusable_secret_keys(&store, &kw).unwrap(), 1);
            assert!(!has_secret(&store));
            pgp::generate(&store, &kw, "Dee <dee@example.org>", None, policy, NOW).unwrap();
            assert!(has_secret(&store));
        }
    }

    #[test]
    fn wrapped_secret_debug_shows_lengths_only() {
        let w = WrappedSecret {
            nonce: MARKER.as_bytes()[..12].to_vec(),
            ciphertext: MARKER.as_bytes().to_vec(),
        };
        let printed = format!("{w:?}");
        assert!(!printed.contains("PLAIN"), "{printed}");
        assert!(printed.contains("nonce_len: 12") && printed.contains("ciphertext_len: 16"));
        let fake = FakePlatformKeyWrap::new();
        assert_eq!(format!("{:?}", bridge(&fake)), "ForeignKeyWrap { .. }");
    }
}
