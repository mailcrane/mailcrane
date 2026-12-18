//! The user's OpenPGP keys for the Encryption screen (#2030, #529, ADR 0010): preview, import,
//! generate, export, delete and list them, the account's screen-lock setting, and removing secret
//! keys whose platform key is gone; and their contacts' keys, learnt from Autocrypt headers and
//! gossip, with the mark a key change leaves until the user has seen it. All of it stays behind
//! the crypto flag (off in every build).
//!
//! Every call is a sync export: the app calls it on `Dispatchers.IO`, never the main thread or an
//! async worker, since it may call the Keystore. Each is a thin shell over a function taking the
//! key wrap, so tests pass their own instead of filling the global slot (#1927).
//!
//! Errors are [`PgpFailure`] codes with no text: never rPGP's or the Keystore's, a file name, an
//! address or a fingerprint. Logs carry the call's name and the code only. User ids are data from
//! outside (AGENTS.md §4): returned as text, never trusted, shown isolated.
//!
//! # Memory, honestly
//!
//! A passphrase crosses as bytes (a Kotlin `ByteArray`, which the app can zero after the call; a
//! `String` it couldn't) and is moved into [`Zeroizing`] on entry, never copied into a `String`,
//! an error, a log or a `Debug`. The secret export's output is moved, not copied, out of its
//! `Zeroizing` buffer. Two kinds of copy are **not** zeroed by the core: UniFFI's transit buffers
//! (the serialised arguments and return values, owned and freed by UniFFI) and the Kotlin arrays,
//! which the JVM frees when it pleases: the same note as `key_wrap.rs`. No call returns an
//! unlocked secret key; the only secret that leaves the core is the user's own locked export.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use mailcrane_core::pgp::autocrypt::{self, PeerKey};
use mailcrane_core::pgp::{self, KeyError, KeyInfo, PgpError, SecretState, StoredKey};
use mailcrane_core::secret_at_rest::{KeyState, KeyWrap, WrapError, WrapPolicy, Wrapped};
use mailcrane_store::{AccountId, PeerKeySource, Store};
use zeroize::Zeroizing;

use crate::key_wrap::key_wrap;

/// Why a key call failed. A code only: the app shows its own sentence for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum PgpFailure {
    /// No such key (or it has no secret part, for a secret export), or no such account.
    #[error("not found")]
    NotFound,
    /// The address isn't the account's own or one of its identities'.
    #[error("unknown address")]
    UnknownAddress,
    /// The data held no key.
    #[error("no keys")]
    NoKeys,
    /// The data is over the size limit.
    #[error("too large")]
    TooLarge,
    /// The data holds more keys than one import takes.
    #[error("too many keys")]
    TooManyKeys,
    /// The data isn't a valid key.
    #[error("malformed")]
    Malformed,
    /// A secret key is locked and no passphrase was given: ask, then call again with the same data.
    #[error("passphrase required")]
    PassphraseRequired,
    /// The passphrase doesn't unlock the key.
    #[error("wrong passphrase")]
    WrongPassphrase,
    /// A new passphrase is empty.
    #[error("passphrase empty")]
    PassphraseEmpty,
    /// A new passphrase is under 8 bytes.
    #[error("passphrase too short")]
    PassphraseTooShort,
    /// A new passphrase is over 1024 bytes.
    #[error("passphrase too long")]
    PassphraseTooLong,
    /// The key has no secret part.
    #[error("no secret")]
    NoSecret,
    /// The secret key is a stub whose secret lives elsewhere (a smartcard, say).
    #[error("stubbed secret")]
    StubbedSecret,
    /// A kind of key or protection this app can't use.
    #[error("unsupported")]
    Unsupported,
    /// The key's passphrase protection (Argon2 memory or passes) needs more than a phone has: it must
    /// be exported again with lower settings. Retyping the passphrase can't help.
    #[error("too costly")]
    TooCostly,
    /// Each key part's passphrase protection is within the limits, but the file's parts together
    /// ask for more Argon2 work than a phone can give: export again with fewer passes on each part,
    /// or fewer protected subkeys. Retyping the passphrase can't help.
    #[error("too costly together")]
    TooCostlyTogether,
    /// The user id can't be used.
    #[error("bad user id")]
    BadUserId,
    /// A debug build takes only keys on example domains.
    #[error("not a test key")]
    NotATestKey,
    /// The secret keys' platform key is gone: they can't be unlocked on this device any more.
    #[error("keys unavailable")]
    KeysUnavailable,
    /// The screen lock is needed first: prompt, then call again.
    #[error("authentication required")]
    AuthenticationRequired,
    /// A stored secret key is damaged.
    #[error("secret damaged")]
    SecretDamaged,
    /// The app hasn't installed its key wrap yet (transient, at start-up): try again. Distinct from
    /// `KeysUnavailable`, which says the keys are lost.
    #[error("key wrap not installed")]
    KeyWrapNotInstalled,
    /// The platform's wrapping failed for another reason.
    #[error("platform")]
    Platform,
    /// The database failed.
    #[error("storage")]
    Storage,
    /// Anything else.
    #[error("internal")]
    Internal,
}

impl From<&KeyError> for PgpFailure {
    fn from(e: &KeyError) -> Self {
        // No `_` arm: a new core variant must be mapped here, not fall into `Internal`.
        match e {
            KeyError::TooLarge { .. } => Self::TooLarge,
            KeyError::TooManyKeys { .. } => Self::TooManyKeys,
            KeyError::NoKeys => Self::NoKeys,
            KeyError::Malformed => Self::Malformed,
            KeyError::PassphraseRequired => Self::PassphraseRequired,
            KeyError::WrongPassphrase => Self::WrongPassphrase,
            KeyError::PassphraseEmpty => Self::PassphraseEmpty,
            KeyError::PassphraseTooShort => Self::PassphraseTooShort,
            KeyError::PassphraseTooLong => Self::PassphraseTooLong,
            KeyError::NoSecret => Self::NoSecret,
            KeyError::StubbedSecret => Self::StubbedSecret,
            KeyError::Unsupported { .. } => Self::Unsupported,
            KeyError::TooCostly => Self::TooCostly,
            KeyError::TooCostlyTogether => Self::TooCostlyTogether,
            KeyError::BadUserId => Self::BadUserId,
            KeyError::DifferentKey | KeyError::Generate | KeyError::Operation => Self::Internal,
        }
    }
}

impl From<&PgpError> for PgpFailure {
    fn from(e: &PgpError) -> Self {
        match e {
            PgpError::Key(k) => k.into(),
            PgpError::Store(_) => Self::Storage,
            PgpError::KeysUnavailable => Self::KeysUnavailable,
            PgpError::AuthenticationRequired => Self::AuthenticationRequired,
            PgpError::SecretDamaged => Self::SecretDamaged,
            PgpError::Platform => Self::Platform,
            PgpError::NotFound => Self::NotFound,
            PgpError::UnknownAddress => Self::UnknownAddress,
            PgpError::NotATestKey => Self::NotATestKey,
        }
    }
}

/// What a key file holds of a key's secret part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PgpSecretKind {
    /// A public key only.
    None,
    /// A secret key with no passphrase.
    Unlocked,
    /// A secret key locked with a passphrase.
    Locked,
    /// A stub whose secret lives elsewhere: it can't be imported as a secret key.
    Stubbed,
}

impl From<SecretState> for PgpSecretKind {
    fn from(s: SecretState) -> Self {
        match s {
            SecretState::None => Self::None,
            SecretState::Unlocked => Self::Unlocked,
            SecretState::Locked => Self::Locked,
            SecretState::Stubbed => Self::Stubbed,
        }
    }
}

/// One key in a file, before it is imported.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct PgpKeyPreview {
    /// Upper-case hex.
    pub fingerprint: String,
    pub key_id: String,
    pub version: u8,
    /// Its certified user ids, in the key's order. Data from outside: show isolated.
    pub user_ids: Vec<String>,
    /// Unix seconds.
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub revoked: bool,
    pub can_encrypt: bool,
    pub can_sign: bool,
    pub secret: PgpSecretKind,
}

impl fmt::Debug for PgpKeyPreview {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgpKeyPreview")
            .field("fingerprint", &self.fingerprint)
            .field("user_ids", &self.user_ids.len())
            .field("secret", &self.secret)
            .finish_non_exhaustive()
    }
}

/// A key an import stored.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ImportedKey {
    pub fingerprint: String,
    /// Whether its secret part is stored (it's one of the user's own keys).
    pub has_secret: bool,
}

/// Where a listed key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PgpKeySource {
    /// The user's own: its secret part is stored.
    Mine,
    /// A public key the user imported, or one of theirs whose secret part was removed.
    Imported,
    /// A peer's own newest `Autocrypt` header (listed by [`pgp_list_peer_keys`] only).
    Autocrypt,
    /// The newest key a third party gossiped for a peer, when it isn't the peer's own (listed by
    /// [`pgp_list_peer_keys`] only).
    Gossip,
}

/// Whether a stored secret part can be used on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PgpSecretState {
    /// No secret part.
    None,
    /// Stored, and its platform key is there (or no key wrap is installed yet to ask).
    Present,
    /// Stored, but its platform key is missing or invalidated (or the row is damaged): it can't be
    /// unlocked. "Remove unusable secret keys" clears it.
    Unavailable,
}

/// What a secret part is wrapped under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PgpProtection {
    /// The platform key that needs nothing.
    Plain,
    /// The platform key that needs a recent screen unlock.
    ScreenLock,
}

impl From<WrapPolicy> for PgpProtection {
    fn from(p: WrapPolicy) -> Self {
        match p {
            WrapPolicy::Plain => Self::Plain,
            WrapPolicy::ScreenLock => Self::ScreenLock,
        }
    }
}

/// One stored key.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct PgpKeyEntry {
    pub fingerprint: String,
    /// Empty when `readable` is false.
    pub key_id: String,
    pub version: u8,
    /// Data from outside: show isolated.
    pub user_ids: Vec<String>,
    pub primary_user_id: Option<String>,
    /// The addresses its user ids name, lower-case, as sending matches them.
    pub addresses: Vec<String>,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    /// When it was added, unix seconds.
    pub added_at: i64,
    pub revoked: bool,
    pub can_encrypt: bool,
    pub can_sign: bool,
    /// False when its public key no longer parses: listed so it can be deleted.
    pub readable: bool,
    pub source: PgpKeySource,
    pub secret: PgpSecretState,
    /// What the secret part is wrapped under; `None` without one.
    pub protection: Option<PgpProtection>,
    /// The account it was made or imported for, while that account exists.
    pub account_id: Option<i64>,
}

impl fmt::Debug for PgpKeyEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgpKeyEntry")
            .field("fingerprint", &self.fingerprint)
            .field("user_ids", &self.user_ids.len())
            .field("addresses", &self.addresses.len())
            .field("source", &self.source)
            .field("secret", &self.secret)
            .field("protection", &self.protection)
            .finish_non_exhaustive()
    }
}

/// One key the account holds for a correspondent (#2030). Everything in it came from mail anyone
/// could have sent: the address and user ids are data, never trusted, shown isolated.
#[derive(Clone, PartialEq, Eq, uniffi::Record)]
pub struct PgpPeerKey {
    /// The correspondent's address, lower-case.
    pub addr: String,
    /// `Autocrypt` (their own header) or `Gossip`.
    pub source: PgpKeySource,
    /// Upper-case hex; empty when `readable` is false.
    pub fingerprint: String,
    /// Empty when `readable` is false.
    pub key_id: String,
    /// Its certified user ids, in the key's order. Data from outside: show isolated.
    pub user_ids: Vec<String>,
    /// Unix seconds; 0 when `readable` is false.
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub revoked: bool,
    pub can_encrypt: bool,
    /// False when the stored key no longer parses: listed anyway, with no details.
    pub readable: bool,
    /// The date of the message that gave the key, unix seconds.
    pub key_timestamp: i64,
    /// The newest date of any message from them; `None` when known only from gossip.
    pub last_seen: Option<i64>,
    /// Their header said `prefer-encrypt=mutual`; always false for gossip.
    pub prefer_encrypt: bool,
    /// When their own key last changed to one of another fingerprint, while the user hasn't
    /// acknowledged it ([`pgp_acknowledge_peer_key_change`]); always `None` for gossip.
    pub key_changed_at: Option<i64>,
    /// The fingerprint of the key the user last knew, before that change; set exactly when
    /// `key_changed_at` is.
    pub previous_fingerprint: Option<String>,
}

impl fmt::Debug for PgpPeerKey {
    // A correspondent's address, user ids and fingerprints identify them (AGENTS.md §4.4).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgpPeerKey")
            .field("source", &self.source)
            .field("user_ids", &self.user_ids.len())
            .field("readable", &self.readable)
            .field("key_changed", &self.key_changed_at.is_some())
            .finish_non_exhaustive()
    }
}

impl From<&PeerKey> for PgpPeerKey {
    fn from(key: &PeerKey) -> Self {
        let e = &key.entry;
        let info = key.info.as_ref();
        Self {
            addr: e.addr.clone(),
            source: match e.source {
                PeerKeySource::Autocrypt => PgpKeySource::Autocrypt,
                PeerKeySource::Gossip => PgpKeySource::Gossip,
            },
            fingerprint: info.map(|i| i.fingerprint.clone()).unwrap_or_default(),
            key_id: info.map(|i| i.key_id.clone()).unwrap_or_default(),
            user_ids: info
                .map(|i| i.user_ids.iter().map(|u| text(u)).collect())
                .unwrap_or_default(),
            created_at: info.map_or(0, |i| i.created_at),
            expires_at: info.and_then(|i| i.expires_at),
            revoked: info.is_some_and(|i| i.revoked),
            can_encrypt: info.is_some_and(|i| i.can_encrypt),
            readable: info.is_some(),
            key_timestamp: e.key_timestamp,
            last_seen: e.last_seen,
            prefer_encrypt: e.prefer_encrypt,
            key_changed_at: e.key_changed_at,
            previous_fingerprint: e.previous_fingerprint.clone(),
        }
    }
}

fn text(user_id: &[u8]) -> String {
    String::from_utf8_lossy(user_id).into_owned()
}

impl From<&KeyInfo> for PgpKeyPreview {
    fn from(info: &KeyInfo) -> Self {
        Self {
            fingerprint: info.fingerprint.clone(),
            key_id: info.key_id.clone(),
            version: info.version,
            user_ids: info.user_ids.iter().map(|u| text(u)).collect(),
            created_at: info.created_at,
            expires_at: info.expires_at,
            revoked: info.revoked,
            can_encrypt: info.can_encrypt,
            can_sign: info.can_sign,
            secret: PgpSecretKind::None,
        }
    }
}

/// `key` as listed; `secret` is what the platform says of its policy.
fn entry(key: &StoredKey, secret: PgpSecretState) -> PgpKeyEntry {
    let info = &key.info;
    let mut addresses: Vec<String> = Vec::new();
    for uid in &info.user_ids {
        if let Some(a) = pgp::user_id_address(uid) {
            if !addresses.contains(&a) {
                addresses.push(a);
            }
        }
    }
    PgpKeyEntry {
        fingerprint: info.fingerprint.clone(),
        key_id: info.key_id.clone(),
        version: info.version,
        user_ids: info.user_ids.iter().map(|u| text(u)).collect(),
        primary_user_id: info
            .primary_user_id
            .and_then(|i| info.user_ids.get(i))
            .map(|u| text(u)),
        addresses,
        created_at: info.created_at,
        expires_at: info.expires_at,
        added_at: key.added_at,
        revoked: info.revoked,
        can_encrypt: info.can_encrypt,
        can_sign: info.can_sign,
        readable: key.readable,
        source: if key.has_secret {
            PgpKeySource::Mine
        } else {
            PgpKeySource::Imported
        },
        secret,
        protection: key.policy.map(PgpProtection::from),
        account_id: key.account.map(|a| a.0),
    }
}

/// Stands in for a key wrap the app hasn't installed: fails every call and remembers it was
/// asked, so the call fails with `KeyWrapNotInstalled` and a call that needs none works.
#[derive(Default)]
struct NotInstalled(AtomicBool);

impl NotInstalled {
    fn fail<T>(&self) -> Result<T, WrapError> {
        self.0.store(true, Ordering::Relaxed);
        Err(WrapError::Failed {
            reason: "no key wrap installed".into(),
        })
    }
}

impl KeyWrap for NotInstalled {
    fn key_state(&self, _: WrapPolicy) -> Result<KeyState, WrapError> {
        self.fail()
    }
    fn create_key(&self, _: WrapPolicy) -> Result<(), WrapError> {
        self.fail()
    }
    fn delete_key(&self, _: WrapPolicy) -> Result<(), WrapError> {
        self.fail()
    }
    fn wrap(&self, _: WrapPolicy, _: &[u8], _: &[u8]) -> Result<Wrapped, WrapError> {
        self.fail()
    }
    fn unwrap(
        &self,
        _: WrapPolicy,
        _: &[u8],
        _: &[u8],
        _: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, WrapError> {
        self.fail()
    }
}

/// Logs a failure by the call's name and its code only.
fn logged(call: &'static str, failure: PgpFailure) -> PgpFailure {
    tracing::debug!(call, ?failure, "pgp key call failed");
    failure
}

/// Runs `f` with `kw`, or with [`NotInstalled`] when there is none.
fn with_key_wrap<T>(
    call: &'static str,
    kw: Option<&dyn KeyWrap>,
    f: impl FnOnce(&dyn KeyWrap) -> Result<T, PgpError>,
) -> Result<T, PgpFailure> {
    match kw {
        Some(kw) => f(kw).map_err(|e| logged(call, (&e).into())),
        None => {
            let missing = NotInstalled::default();
            let result = f(&missing);
            // Asked at all, it fails, even where the core read the failure as "usable" (the
            // unusable-key count would otherwise say 0 before the app installs its key wrap).
            if missing.0.load(Ordering::Relaxed) {
                return Err(logged(call, PgpFailure::KeyWrapNotInstalled));
            }
            result.map_err(|e| logged(call, (&e).into()))
        }
    }
}

fn installed() -> Option<Arc<dyn KeyWrap>> {
    key_wrap().ok()
}

fn open(call: &'static str, db_path: &str) -> Result<Store, PgpFailure> {
    Store::open(db_path).map_err(|_| logged(call, PgpFailure::Storage))
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Whether this build takes only test keys (on example domains), and labels what it makes TEST
/// (ADR 0010): true in a debug build. The app shows the label and the import note from it.
#[uniffi::export]
pub fn pgp_test_keys_only() -> bool {
    cfg!(debug_assertions)
}

/// The keys in `data` (armored or binary, a keyring is fine), parsed but not stored, so the user
/// sees what an import adds. Needs no passphrase and no key wrap.
#[uniffi::export]
pub fn pgp_preview_keys(data: Vec<u8>) -> Result<Vec<PgpKeyPreview>, PgpFailure> {
    // The file may hold an unprotected secret key: this copy is zeroed when dropped. UniFFI's
    // buffer and the parser's copies are not (see "Memory, honestly" above).
    let data = Zeroizing::new(data);
    let keys = pgp::preview(&data).map_err(|e| logged("pgp_preview_keys", (&e).into()))?;
    Ok(keys
        .iter()
        .map(|k| PgpKeyPreview {
            secret: k.secret_state().into(),
            ..PgpKeyPreview::from(k.info())
        })
        .collect())
}

/// Imports every key in `data` for the account, a secret key unlocked with `passphrase` and
/// wrapped under the account's policy. All or nothing. A locked key with no passphrase is
/// `PassphraseRequired`: ask, then call again with the same data.
#[uniffi::export]
pub fn pgp_import_keys(
    db_path: String,
    account_id: i64,
    data: Vec<u8>,
    passphrase: Option<Vec<u8>>,
) -> Result<Vec<ImportedKey>, PgpFailure> {
    // The file may hold an unprotected secret key: this copy is zeroed when dropped. UniFFI's
    // buffer and the parser's copies are not (see "Memory, honestly" above).
    let data = Zeroizing::new(data);
    let passphrase = passphrase.map(Zeroizing::new);
    import_keys(
        installed().as_deref(),
        &db_path,
        account_id,
        &data,
        passphrase.as_ref().map(|p| p.as_slice()),
    )
}

fn import_keys(
    kw: Option<&dyn KeyWrap>,
    db_path: &str,
    account_id: i64,
    data: &[u8],
    passphrase: Option<&[u8]>,
) -> Result<Vec<ImportedKey>, PgpFailure> {
    const CALL: &str = "pgp_import_keys";
    let store = open(CALL, db_path)?;
    let account = AccountId(account_id);
    with_key_wrap(CALL, kw, |kw| {
        let policy = pgp::policy_for(&store, account)?;
        let fingerprints = pgp::import(
            &store,
            kw,
            data,
            passphrase,
            Some(account),
            policy,
            unix_now(),
        )?;
        fingerprints
            .into_iter()
            .map(|fingerprint| {
                let has_secret = store
                    .pgp_key(&fingerprint)?
                    .is_some_and(|row| row.wrapped.is_some());
                Ok(ImportedKey {
                    fingerprint,
                    has_secret,
                })
            })
            .collect()
    })
}

/// Makes a key for `address` (the account's own or one of its identities') under the account's
/// policy; the core builds the user id from `display_name`. Returns the fingerprint.
#[uniffi::export]
pub fn pgp_generate_key(
    db_path: String,
    account_id: i64,
    address: String,
    display_name: String,
) -> Result<String, PgpFailure> {
    generate_key(
        installed().as_deref(),
        &db_path,
        account_id,
        &address,
        &display_name,
    )
}

fn generate_key(
    kw: Option<&dyn KeyWrap>,
    db_path: &str,
    account_id: i64,
    address: &str,
    display_name: &str,
) -> Result<String, PgpFailure> {
    const CALL: &str = "pgp_generate_key";
    let store = open(CALL, db_path)?;
    with_key_wrap(CALL, kw, |kw| {
        pgp::generate_for_address(
            &store,
            kw,
            AccountId(account_id),
            address,
            display_name,
            unix_now(),
        )
    })
}

/// The stored key's public part, armored. Works for any listed key; needs no key wrap.
#[uniffi::export]
pub fn pgp_export_public_key(db_path: String, fingerprint: String) -> Result<String, PgpFailure> {
    const CALL: &str = "pgp_export_public_key";
    let store = open(CALL, &db_path)?;
    pgp::export_public(&store, &fingerprint).map_err(|e| logged(CALL, (&e).into()))
}

/// The user's secret key, locked with `new_passphrase` (AES-256, iterated and salted SHA-256
/// S2K) and armored, for a backup. `NotFound` for a key with no secret part;
/// `AuthenticationRequired` under the screen-lock policy (prompt, then call again). The
/// passphrase is checked first: empty, under 8 or over 1024 bytes are refused.
#[uniffi::export]
pub fn pgp_export_secret_key(
    db_path: String,
    fingerprint: String,
    new_passphrase: Vec<u8>,
) -> Result<Vec<u8>, PgpFailure> {
    let passphrase = Zeroizing::new(new_passphrase);
    export_secret_key(installed().as_deref(), &db_path, &fingerprint, &passphrase)
}

fn export_secret_key(
    kw: Option<&dyn KeyWrap>,
    db_path: &str,
    fingerprint: &str,
    passphrase: &[u8],
) -> Result<Vec<u8>, PgpFailure> {
    const CALL: &str = "pgp_export_secret_key";
    let store = open(CALL, db_path)?;
    let mut armored = with_key_wrap(CALL, kw, |kw| {
        pgp::export_secret(&store, kw, fingerprint, passphrase)
    })?;
    // Moved out, not copied: the emptied buffer is what's zeroed on drop.
    Ok(std::mem::take(&mut *armored))
}

/// Deletes the key, public and secret; `false` if there was none. The platform keys stay (other
/// keys share them). Messages opened with it are dropped from memory.
#[uniffi::export]
pub fn pgp_delete_key(db_path: String, fingerprint: String) -> Result<bool, PgpFailure> {
    const CALL: &str = "pgp_delete_key";
    let store = open(CALL, &db_path)?;
    let deleted = pgp::delete(&store, &fingerprint).map_err(|e| logged(CALL, (&e).into()))?;
    crate::opened_cache::forget_database(store.cache_scope());
    Ok(deleted)
}

/// Every stored key (the user's own and those they imported; never a peer's Autocrypt or gossip
/// key). Unwraps nothing, so it never raises a screen-lock prompt: whether a secret part is usable
/// comes from asking the platform once per policy. With no key wrap installed yet, a stored secret
/// part is `Present`.
#[uniffi::export]
pub fn pgp_list_keys(db_path: String) -> Result<Vec<PgpKeyEntry>, PgpFailure> {
    list_keys(installed().as_deref(), &db_path)
}

fn list_keys(kw: Option<&dyn KeyWrap>, db_path: &str) -> Result<Vec<PgpKeyEntry>, PgpFailure> {
    const CALL: &str = "pgp_list_keys";
    let store = open(CALL, db_path)?;
    let keys = pgp::list(&store).map_err(|e| logged(CALL, (&e).into()))?;
    let mut unusable: [Option<bool>; 2] = [None, None];
    Ok(keys
        .iter()
        .map(|key| {
            let secret = match (key.has_secret, key.policy, kw) {
                (false, _, _) => PgpSecretState::None,
                // A code this build doesn't know won't unwrap.
                (true, None, _) => PgpSecretState::Unavailable,
                (true, Some(_), None) => PgpSecretState::Present,
                (true, Some(policy), Some(kw)) => {
                    let slot = &mut unusable[usize::from(policy == WrapPolicy::ScreenLock)];
                    if *slot.get_or_insert_with(|| pgp::policy_unusable(kw, policy)) {
                        PgpSecretState::Unavailable
                    } else {
                        PgpSecretState::Present
                    }
                }
            };
            entry(key, secret)
        })
        .collect())
}

/// How many secret keys [`pgp_remove_unusable_secret_keys`] would clear now. Unwraps nothing.
#[uniffi::export]
pub fn pgp_unusable_secret_key_count(db_path: String) -> Result<u32, PgpFailure> {
    unusable_secret_key_count(installed().as_deref(), &db_path)
}

fn unusable_secret_key_count(kw: Option<&dyn KeyWrap>, db_path: &str) -> Result<u32, PgpFailure> {
    const CALL: &str = "pgp_unusable_secret_key_count";
    let store = open(CALL, db_path)?;
    with_key_wrap(CALL, kw, |kw| pgp::unusable_secret_key_count(&store, kw)).map(count)
}

/// Clears every secret key whose platform key is gone, keeping the public parts, so new keys can
/// be made. Unwraps nothing. Returns how many were cleared.
#[uniffi::export]
pub fn pgp_remove_unusable_secret_keys(db_path: String) -> Result<u32, PgpFailure> {
    remove_unusable_secret_keys(installed().as_deref(), &db_path)
}

fn remove_unusable_secret_keys(kw: Option<&dyn KeyWrap>, db_path: &str) -> Result<u32, PgpFailure> {
    const CALL: &str = "pgp_remove_unusable_secret_keys";
    // Refused before anything is read: without the platform's verdict the call would fail after
    // clearing the damaged rows it needs no verdict for (#2077 self-review).
    if kw.is_none() {
        return Err(logged(CALL, PgpFailure::KeyWrapNotInstalled));
    }
    let store = open(CALL, db_path)?;
    with_key_wrap(CALL, kw, |kw| pgp::remove_unusable_secret_keys(&store, kw)).map(count)
}

/// Whether the account's secret keys need the screen lock. `NotFound` for an unknown account.
#[uniffi::export]
pub fn pgp_get_screen_lock(db_path: String, account_id: i64) -> Result<bool, PgpFailure> {
    const CALL: &str = "pgp_get_screen_lock";
    let store = open(CALL, &db_path)?;
    pgp::policy_for(&store, AccountId(account_id))
        .map(|p| p == WrapPolicy::ScreenLock)
        .map_err(|e| logged(CALL, (&e).into()))
}

/// Turns the account's screen-lock setting on or off and re-wraps its secret keys: all or
/// nothing, and safe to repeat. `AuthenticationRequired` when the user must unlock first (prompt,
/// then call again); nothing has changed then. With no key to re-wrap the platform isn't asked.
#[uniffi::export]
pub fn pgp_set_screen_lock(
    db_path: String,
    account_id: i64,
    require: bool,
) -> Result<(), PgpFailure> {
    set_screen_lock(installed().as_deref(), &db_path, account_id, require)
}

fn set_screen_lock(
    kw: Option<&dyn KeyWrap>,
    db_path: &str,
    account_id: i64,
    require: bool,
) -> Result<(), PgpFailure> {
    const CALL: &str = "pgp_set_screen_lock";
    let store = open(CALL, db_path)?;
    with_key_wrap(CALL, kw, |kw| {
        pgp::set_screen_lock(&store, kw, AccountId(account_id), require)
    })?;
    // A message opened under the old setting mustn't outlive it.
    crate::opened_cache::forget_database(store.cache_scope());
    Ok(())
}

/// One page of the account's contacts' keys (#2030): each correspondent's own Autocrypt key, then
/// the gossiped one when it's another key, ordered by address. `after_addr` and `after_gossip`
/// are the last entry of the page before: its `addr`, and whether its `source` is `Gossip`
/// (`after_addr` `None` for the first page; `after_gossip` is then ignored). Returns at most
/// `limit` (1 to 200; 0 counts as 1); a page shorter than asked is the last. A contact added by
/// sync between two pages is never listed twice nor makes another skipped. Read-only: needs no
/// key wrap. `NotFound` for an unknown account.
#[uniffi::export]
pub fn pgp_list_peer_keys(
    db_path: String,
    account_id: i64,
    after_addr: Option<String>,
    after_gossip: bool,
    limit: u32,
) -> Result<Vec<PgpPeerKey>, PgpFailure> {
    const CALL: &str = "pgp_list_peer_keys";
    let store = open(CALL, &db_path)?;
    let source = if after_gossip {
        PeerKeySource::Gossip
    } else {
        PeerKeySource::Autocrypt
    };
    let after = after_addr.as_deref().map(|addr| (addr, source));
    let keys = autocrypt::peer_keys(&store, AccountId(account_id), after, limit, unix_now())
        .map_err(|e| logged(CALL, (&e).into()))?;
    Ok(keys.iter().map(PgpPeerKey::from).collect())
}

/// Clears the key-change mark on `addr`'s key once the user has seen the change. `fingerprint` and
/// `key_changed_at` are the [`PgpPeerKey::fingerprint`] (empty for an unreadable key) and
/// [`PgpPeerKey::key_changed_at`] the user was shown: if the key changed again since, even back
/// to the same key, the mark stays and this is `false`, so list again. `false` too when there was
/// no mark (safe to repeat). Needs no key wrap. `NotFound` for an unknown account.
#[uniffi::export]
pub fn pgp_acknowledge_peer_key_change(
    db_path: String,
    account_id: i64,
    addr: String,
    fingerprint: String,
    key_changed_at: i64,
) -> Result<bool, PgpFailure> {
    const CALL: &str = "pgp_acknowledge_peer_key_change";
    let store = open(CALL, &db_path)?;
    autocrypt::acknowledge_key_change(
        &store,
        AccountId(account_id),
        &addr,
        &fingerprint,
        key_changed_at,
        unix_now(),
    )
    .map_err(|e| logged(CALL, (&e).into()))
}

#[cfg(test)]
#[path = "pgp_keys_tests.rs"]
mod tests;
