//! OpenPGP keys in the store (#525, ADR 0010): generate, import, export, delete.
//!
//! Public keys are kept in the clear. A user's own secret key is kept unlocked (without its
//! OpenPGP passphrase) and wrapped by the platform key through [`crate::secret_at_rest`], with the
//! fingerprint in the AAD; the unwrapped key never touches disk. When the platform key is gone
//! (a device transfer, the screen lock removed) the secret keys are [`PgpError::KeysUnavailable`]
//! and [`remove_unusable_secret_keys`] clears them so a new platform key can be made.
//!
//! [`open_protected`] opens an encrypted or signed message with them when it's read (#526).
//! [`protect`] signs and encrypts a message to send with them (#527).
//! [`autocrypt`] keeps Autocrypt Level 1 peer state and writes the header on sent mail (#528).
//!
//! Nothing here reaches the app yet: it stays behind the crypto flag (#529).

pub mod autocrypt;
mod keys;
mod open;
mod send;

pub use keys::{
    export_secret, generate_for_address, policy_for, policy_unusable, preview, set_screen_lock,
    unusable_secret_key_count, user_id_address, MAX_KEY_NAME_CHARS,
};
pub(crate) use open::wipe;
pub use open::{
    may_be_for, open_protected, open_stored, Binding, CannotDecrypt, Content, ContentKind,
    Coverage, CryptoStatus, Encryption, Integrity, Opened, PublicKey, Recipients, Scheme, Secrets,
    Signature, SmimeDetail, MAX_LAYERS,
};
pub(crate) use send::protect_subject;
pub use send::{
    encrypt_to_self, encryption_keys, protect, BccCopy, EncryptionKeys, ProtectError, Protected,
    Security, MAX_PROTECTED_BYTES,
};

use std::collections::BTreeMap;

use mailcrane_pgp::SecretKeyMaterial;
pub use mailcrane_pgp::{KeyError, KeyInfo, ParsedKey, SecretState};
use mailcrane_store::{AccountId, PgpKeyRow, Store, StoreError, WrappedPrivate};

use crate::secret_at_rest::{self, KeyState, KeyWrap, WrapError, WrapPolicy, Wrapped};

/// The AAD label for a wrapped OpenPGP secret key.
pub const SECRET_LABEL: &str = "mailcrane/pgp-secret";

/// Why an OpenPGP key operation failed. No variant carries key material or a passphrase.
#[derive(Debug, thiserror::Error)]
pub enum PgpError {
    /// The key data was refused (malformed, too large, wrong passphrase, a stub, …).
    #[error(transparent)]
    Key(#[from] KeyError),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The platform key that wrapped the secret keys is gone or invalidated: they can't be
    /// recovered. [`remove_unusable_secret_keys`] clears them.
    #[error("the secret keys can't be unlocked on this device any more")]
    KeysUnavailable,
    /// The platform key needs the user's screen lock first.
    #[error("the screen lock is needed first")]
    AuthenticationRequired,
    /// A wrapped secret key didn't unwrap with its own fingerprint (tampered, or copied from another
    /// row).
    #[error("a stored secret key is damaged")]
    SecretDamaged,
    /// The platform's wrapping failed for another reason.
    #[error("the platform couldn't wrap or unwrap the key")]
    Platform,
    /// No stored key has this fingerprint, or it has no secret part; or no account has this id.
    #[error("no such key")]
    NotFound,
    /// The address isn't the account's own or one of its identities' (#2030).
    #[error("the address isn't one of the account's")]
    UnknownAddress,
    /// Debug builds import only keys whose addresses are on RFC 2606 domains (example.com, .net,
    /// .org and their subdomains, and .test, .example, .invalid, .localhost), so no real person's
    /// key gets into a test install (AGENTS.md: no real personal data).
    #[error("debug builds import only keys on example domains")]
    NotATestKey,
}

impl From<WrapError> for PgpError {
    fn from(e: WrapError) -> Self {
        match e {
            WrapError::Invalidated => Self::KeysUnavailable,
            WrapError::AuthenticationRequired => Self::AuthenticationRequired,
            WrapError::Mismatch => Self::SecretDamaged,
            WrapError::Failed { .. } => Self::Platform,
        }
    }
}

/// A stored key, as the app lists it. User ids are data from outside (AGENTS.md §4).
#[derive(Clone, PartialEq, Eq)]
pub struct StoredKey {
    /// What the key's verified self-signatures say.
    pub info: KeyInfo,
    /// Whether this install holds its secret part (it's one of the user's own keys).
    pub has_secret: bool,
    /// The policy its secret part is wrapped under; `None` with no secret part, or with a policy
    /// code this build doesn't know (a damaged row, whose secret won't unwrap).
    pub policy: Option<WrapPolicy>,
    /// False when the stored public key no longer parses (say after a library upgrade made parsing
    /// stricter): `info` then holds only the fingerprint, version and creation time from the row,
    /// with no user ids and no capabilities. The row is listed anyway, so it can be seen and deleted.
    pub readable: bool,
    /// The account it was made or imported for, if that account still exists.
    pub account: Option<AccountId>,
    /// When it was added, unix seconds.
    pub added_at: i64,
}

impl std::fmt::Debug for StoredKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredKey")
            .field("info", &self.info)
            .field("has_secret", &self.has_secret)
            .field("policy", &self.policy)
            .field("readable", &self.readable)
            .field("account", &self.account)
            .finish()
    }
}

/// Makes a new key for `user_id` and stores it, its secret part wrapped under `policy`. Returns its
/// fingerprint. With an `account`, that account's screen-lock setting decides in the end: `policy`
/// should be [`policy_for`] it, and if the setting changes meanwhile the key is wrapped again under
/// the new one.
pub fn generate(
    store: &Store,
    kw: &dyn KeyWrap,
    user_id: &str,
    account: Option<AccountId>,
    policy: WrapPolicy,
    now: i64,
) -> Result<String, PgpError> {
    check_test_user_ids([user_id.as_bytes()])?;
    let secret = mailcrane_pgp::generate(user_id)?;
    for attempt in 0..RACE_ATTEMPTS {
        let policy = current_policy(store, account, policy, attempt)?;
        let mut batch = Batch::default();
        batch.add_secret(store, kw, &secret, account, policy)?;
        if batch.write(store, account, now)?.is_some() {
            return Ok(secret.info().fingerprint.clone());
        }
    }
    Err(raced())
}

/// How many times a write that wraps a secret key starts again when the screen-lock setting it
/// read changed under it (the switch and an import running at once); each attempt writes nothing
/// until it has checked the setting inside its own transaction.
pub(crate) const RACE_ATTEMPTS: usize = 3;

/// The error once every attempt lost the race: a storage failure, since nothing was written.
pub(crate) fn raced() -> PgpError {
    PgpError::Store(StoreError::Invalid {
        field: "pgp_require_screen_lock",
    })
}

/// The policy to wrap under: the caller's on the first attempt, the account's setting read again
/// on a retry (the race was over that setting).
fn current_policy(
    store: &Store,
    account: Option<AccountId>,
    policy: WrapPolicy,
    attempt: usize,
) -> Result<WrapPolicy, PgpError> {
    match account {
        Some(account) if attempt > 0 => policy_for(store, account),
        _ => Ok(policy),
    }
}

/// Imports every key in `input` (armored or binary; a keyring is fine). Public keys are stored
/// public; a secret key is unlocked with `passphrase` and stored wrapped under `policy`. Nothing is
/// stored unless every key is accepted: a wrong passphrase or a GnuPG stub refuses the whole
/// import. A key already stored is merged with the new copy, never replaced, so a stale or
/// stripped copy can't erase a revocation (#824 review). Returns the fingerprints. A secret key
/// stays with the account that holds its secret already, else belongs to `account`
/// (`secret_owner`), and that account's screen-lock setting decides
/// its policy in the end, as in [`generate`]; `policy` is used as given for a key with no account.
/// A public copy alone never gives `account` a key that has no account but still holds a secret:
/// that secret is wrapped under its old account's setting, which may be weaker.
pub fn import(
    store: &Store,
    kw: &dyn KeyWrap,
    input: &[u8],
    passphrase: Option<&[u8]>,
    account: Option<AccountId>,
    policy: WrapPolicy,
    now: i64,
) -> Result<Vec<String>, PgpError> {
    import_all(store, kw, &[input], passphrase, account, policy, now)
}

/// [`import`] for several inputs at once, each parsed on its own (an input may hold one armored
/// block only). Every input is parsed, checked and wrapped before anything is written, and all of
/// them are written in one transaction, so a bad input stores nothing from the others (#1666
/// review). The key count and unlock-cost limits apply to all the inputs together, and no key is
/// unlocked until every input has parsed. The passphrase is tried on every secret key.
pub fn import_all(
    store: &Store,
    kw: &dyn KeyWrap,
    inputs: &[&[u8]],
    passphrase: Option<&[u8]>,
    account: Option<AccountId>,
    policy: WrapPolicy,
    now: i64,
) -> Result<Vec<String>, PgpError> {
    enum Ready {
        Public(Vec<u8>),
        Secret(SecretKeyMaterial),
    }
    // Every input parsed, and the limits checked over all of them together, before any key is
    // unlocked: several files can't add up past what one may cost (#1666 self-review).
    let mut keys = Vec::new();
    for input in inputs {
        keys.extend(mailcrane_pgp::parse_keys(input)?);
        if keys.len() > mailcrane_pgp::MAX_KEYS {
            return Err(KeyError::TooManyKeys {
                max: mailcrane_pgp::MAX_KEYS,
            }
            .into());
        }
    }
    // Before any key derivation: a hostile file can't keep the phone busy for minutes.
    mailcrane_pgp::check_unlock_cost(&keys)?;
    let mut ready = Vec::new();
    for key in keys {
        // Every user id packet, verified or not: an unsigned one is stored too.
        check_test_user_ids(key.all_user_ids().iter().map(Vec::as_slice))?;
        ready.push(match key.secret_state() {
            SecretState::None => Ready::Public(key.public_key_bytes()?),
            SecretState::Stubbed => return Err(KeyError::StubbedSecret.into()),
            SecretState::Unlocked | SecretState::Locked => {
                Ready::Secret(mailcrane_pgp::unlock(key, passphrase)?)
            }
        });
    }
    // Merged and wrapped in memory first, so a failure here (a wrap error, a stored copy that won't
    // merge) stores nothing; then every write in one transaction (AGENTS.md §3, #857 review).
    for attempt in 0..RACE_ATTEMPTS {
        let policy = current_policy(store, account, policy, attempt)?;
        let mut batch = Batch::default();
        // Every public part first, a secret's own too, and only then the secrets, each wrapped
        // from its key's final merged copy: a public copy later in the import (a revocation, a new
        // user id) reaches the wrapped secret as it reaches the stored row (#2659).
        for item in &ready {
            match item {
                Ready::Public(bytes) => batch.add_public(store, bytes)?,
                Ready::Secret(secret) => batch.add_public(store, &secret.public_key_bytes()?)?,
            };
        }
        for item in &ready {
            if let Ready::Secret(secret) = item {
                batch.wrap_secret(store, kw, secret, account, policy)?;
            }
        }
        if let Some(fingerprints) = batch.write(store, account, now)? {
            return Ok(fingerprints);
        }
    }
    Err(raced())
}

/// Keys merged and wrapped in memory, written in one transaction by [`Batch::write`].
#[derive(Default)]
struct Batch {
    /// Fingerprints in the order first seen.
    order: Vec<String>,
    /// Each key's public part, merged with the stored copy and with earlier copies in this batch.
    public: BTreeMap<String, (Vec<u8>, KeyInfo)>,
    /// Wrapped secret parts.
    secret: BTreeMap<String, WrappedPrivate>,
}

impl Batch {
    /// Merges a public key with what's stored or already in the batch (merging a new key with
    /// itself cleans it of anything not self-signed), and returns the merged copy.
    fn add_public(&mut self, store: &Store, public: &[u8]) -> Result<Vec<u8>, PgpError> {
        let fingerprint = mailcrane_pgp::public_key_info(public)?.fingerprint;
        let base = match self.public.get(&fingerprint) {
            Some((bytes, _)) => Some(bytes.clone()),
            None => store.pgp_key(&fingerprint)?.map(|row| row.public_key),
        };
        let merged = mailcrane_pgp::merge_public(base.as_deref().unwrap_or(public), public)?;
        let info = mailcrane_pgp::public_key_info(&merged)?;
        if !self.public.contains_key(&fingerprint) {
            self.order.push(fingerprint.clone());
        }
        self.public.insert(fingerprint, (merged.clone(), info));
        Ok(merged)
    }

    /// Merges the secret key's public part like [`Batch::add_public`], and wraps the secret
    /// ([`Batch::wrap_secret`]). For a batch of one secret; an import merges every public part
    /// first.
    fn add_secret(
        &mut self,
        store: &Store,
        kw: &dyn KeyWrap,
        secret: &SecretKeyMaterial,
        account: Option<AccountId>,
        policy: WrapPolicy,
    ) -> Result<(), PgpError> {
        self.add_public(store, &secret.public_key_bytes()?)?;
        self.wrap_secret(store, kw, secret, account, policy)
    }

    /// Wraps the secret rebuilt with the signatures of its key's merged public copy in this batch,
    /// so the unwrapped key never says less than the stored public row (a revocation, a renewed
    /// expiry; #857 review). Its public part must be in the batch already
    /// ([`Batch::add_public`]); merge every public part of an import first, so the copy is the
    /// final one (#2659).
    fn wrap_secret(
        &mut self,
        store: &Store,
        kw: &dyn KeyWrap,
        secret: &SecretKeyMaterial,
        account: Option<AccountId>,
        policy: WrapPolicy,
    ) -> Result<(), PgpError> {
        let fingerprint = mailcrane_pgp::public_key_info(&secret.public_key_bytes()?)?.fingerprint;
        let merged = match self.public.get(&fingerprint) {
            Some((bytes, _)) => bytes.clone(),
            None => self.add_public(store, &secret.public_key_bytes()?)?,
        };
        let secret = secret.with_public_signatures(&merged)?;
        let fingerprint = secret.info().fingerprint.clone();
        // The secret is wrapped under its owner's setting ([`secret_owner`]), never a weaker one
        // from another account.
        let policy = match secret_owner(store.pgp_key(&fingerprint)?.as_ref(), account) {
            Some(owner) if Some(owner) != account => policy_for(store, owner)?,
            _ => policy,
        };
        let wrapped = secret_at_rest::wrap_secret(
            kw,
            policy,
            SECRET_LABEL,
            fingerprint.as_bytes(),
            secret.expose(),
            store.pgp_wrapped_under(policy.code())?,
        )?;
        self.secret.insert(
            fingerprint,
            WrappedPrivate {
                ciphertext: wrapped.ciphertext,
                nonce: wrapped.nonce,
                policy: policy.code(),
            },
        );
        Ok(())
    }

    /// Writes every key in one transaction: all of them or none. Returns the fingerprints, or
    /// `None`, with nothing written, when a secret's account no longer has the setting it was
    /// wrapped for (the screen-lock switch ran meanwhile): wrap again and retry.
    fn write(
        self,
        store: &Store,
        account: Option<AccountId>,
        now: i64,
    ) -> Result<Option<Vec<String>>, StoreError> {
        let Batch {
            order,
            public,
            secret,
        } = self;
        store
            .in_transaction(|tx| {
                // Each secret's owner, once it is known to exist.
                let mut owners = BTreeMap::new();
                for (fingerprint, wrapped) in &secret {
                    let row = tx.pgp_key(fingerprint)?;
                    let Some(owner) = secret_owner(row.as_ref(), account) else {
                        continue;
                    };
                    let expected = match tx.pgp_require_screen_lock(owner)? {
                        Some(true) => WrapPolicy::ScreenLock.code(),
                        Some(false) => WrapPolicy::Plain.code(),
                        // Removed meanwhile, and the key has another account: the secret was
                        // wrapped for the removed one, maybe weaker than the key's own setting,
                        // so start again (#2030 self-review).
                        None if row.is_some_and(|row| row.account.is_some()) => return Ok(None),
                        // Removed meanwhile: the key will have no account, any policy will do.
                        None => continue,
                    };
                    if wrapped.policy != expected {
                        return Ok(None);
                    }
                    owners.insert(fingerprint, owner);
                }
                for fingerprint in &order {
                    let Some((bytes, info)) = public.get(fingerprint) else {
                        continue;
                    };
                    // A public copy never adopts a key left with no account whose secret is still
                    // stored: that secret is wrapped under its old account's setting, maybe weaker
                    // than this one's (#2030 review). A secret in this batch is wrapped for this
                    // account (checked above), so it may adopt.
                    let adopts = secret.contains_key(fingerprint)
                        || !tx
                            .pgp_key(fingerprint)?
                            .is_some_and(|row| row.account.is_none() && row.wrapped.is_some());
                    let primary_user_id = info
                        .primary_user_id
                        .and_then(|i| info.user_ids.get(i))
                        .map(|id| String::from_utf8_lossy(id).into_owned());
                    tx.upsert_pgp_public_key(&PgpKeyRow {
                        fingerprint: fingerprint.clone(),
                        key_version: info.version,
                        public_key: bytes.clone(),
                        primary_user_id,
                        created_at: info.created_at,
                        added_at: now,
                        account: if adopts { account } else { None },
                        wrapped: None,
                    })?;
                    if let Some(wrapped) = secret.get(fingerprint) {
                        tx.set_pgp_wrapped_private(fingerprint, wrapped)?;
                        if let Some(owner) = owners.get(fingerprint) {
                            tx.set_pgp_key_account(fingerprint, *owner)?;
                        }
                    }
                }
                Ok(Some(()))
            })
            .map(|done| done.map(|()| order))
    }
}

/// The account a secret key stored for `account` belongs to, given its stored row: the row's
/// account when that account holds its secret already (or when no account imports it), else
/// `account`. So a secret imported for an account is that account's even when another account
/// held the key public-only, and is wrapped under its setting, never the other's weaker one
/// (#2030 review); and a key already holding a secret stays with its owner.
fn secret_owner(row: Option<&PgpKeyRow>, account: Option<AccountId>) -> Option<AccountId> {
    match row {
        Some(row) if row.account.is_some() && (row.wrapped.is_some() || account.is_none()) => {
            row.account
        }
        _ => account,
    }
}

/// The stored key's public part, ASCII-armored, to share.
pub fn export_public(store: &Store, fingerprint: &str) -> Result<String, PgpError> {
    let row = store.pgp_key(fingerprint)?.ok_or(PgpError::NotFound)?;
    Ok(mailcrane_pgp::public_armored(&row.public_key)?)
}

/// Every stored key, by fingerprint. A row whose public key no longer parses is listed with
/// `readable: false`, so it can still be seen and deleted (#857 review).
pub fn list(store: &Store) -> Result<Vec<StoredKey>, PgpError> {
    Ok(store
        .pgp_keys()?
        .into_iter()
        .map(|row| {
            let parsed = mailcrane_pgp::public_key_info(&row.public_key).ok();
            let readable = parsed.is_some();
            let info = parsed.unwrap_or_else(|| KeyInfo {
                fingerprint: row.fingerprint.clone(),
                key_id: String::new(),
                version: row.key_version,
                user_ids: Vec::new(),
                primary_user_id: None,
                created_at: row.created_at,
                expires_at: None,
                revoked: false,
                can_encrypt: false,
                can_sign: false,
                decryption_ids: Vec::new(),
            });
            StoredKey {
                info,
                has_secret: row.wrapped.is_some(),
                policy: row
                    .wrapped
                    .as_ref()
                    .and_then(|w| WrapPolicy::from_code(w.policy)),
                readable,
                account: row.account,
                added_at: row.added_at,
            }
        })
        .collect())
}

/// Deletes a key, public and secret. Returns false if there was none.
pub fn delete(store: &Store, fingerprint: &str) -> Result<bool, PgpError> {
    Ok(store.delete_pgp_key(fingerprint)?)
}

/// The user's secret key, unwrapped, to sign or decrypt with. Held in memory only, zeroed on drop.
///
/// It carries what the stored public row says (#2664): a later public-only import (a revocation, a
/// user ID, a renewed expiry) updates only that row, so its signatures are merged in on read, the
/// union of both copies with only what the primary key signed kept
/// ([`mailcrane_pgp::merge_public`]); the wrapped secret itself is never rewritten here. A row of
/// another key is [`PgpError::SecretDamaged`], never mixed in; a row that no longer parses, is too
/// large to merge or can't be rebuilt into the key leaves the key as it was wrapped, with a warning
/// logged.
pub fn secret_key(
    store: &Store,
    kw: &dyn KeyWrap,
    fingerprint: &str,
) -> Result<SecretKeyMaterial, PgpError> {
    let row = store.pgp_key(fingerprint)?.ok_or(PgpError::NotFound)?;
    let wrapped = row.wrapped.ok_or(PgpError::NotFound)?;
    let policy = WrapPolicy::from_code(wrapped.policy).ok_or(PgpError::SecretDamaged)?;
    let blob = Wrapped {
        nonce: wrapped.nonce,
        ciphertext: wrapped.ciphertext,
    };
    let bytes =
        secret_at_rest::unwrap_secret(kw, policy, SECRET_LABEL, fingerprint.as_bytes(), &blob)?;
    let secret = SecretKeyMaterial::from_unwrapped(bytes)?;
    // The blob's AAD names the fingerprint, but check the key itself too.
    if secret.info().fingerprint != fingerprint {
        return Err(PgpError::SecretDamaged);
    }
    let merged = mailcrane_pgp::merge_public(&secret.public_key_bytes()?, &row.public_key)
        .and_then(|merged| secret.with_public_signatures(&merged));
    match merged {
        Ok(merged) => Ok(merged),
        Err(KeyError::DifferentKey) => Err(PgpError::SecretDamaged),
        Err(e) => {
            // The error's kind only, never key data (AGENTS.md §4): a revocation only the row
            // holds isn't on the key returned.
            tracing::warn!(error = %e, "pgp: the stored public key was not merged into the secret key");
            Ok(secret)
        }
    }
}

/// Clears every secret key that can't be unwrapped any more because its platform key is gone, or
/// whose policy code this build doesn't know (a damaged row), keeping their public parts, so the
/// policy's platform key can be made again (ADR 0010). Returns how many were cleared.
///
/// It asks the platform once per policy whether its key is missing or invalidated, and unwraps
/// nothing: no key is decrypted, and no screen-lock prompt is raised (#857 review). Every verdict
/// is reached before anything is cleared, and the clears run in one transaction, each only while
/// the row still holds the blob that was judged: a secret stored again meanwhile is kept.
pub fn remove_unusable_secret_keys(store: &Store, kw: &dyn KeyWrap) -> Result<usize, PgpError> {
    let mut gone: BTreeMap<i64, bool> = BTreeMap::new();
    let mut doomed = Vec::new();
    for row in store.pgp_keys()? {
        let Some(wrapped) = row.wrapped else {
            continue;
        };
        // An unknown policy code is damage: no platform key can unwrap it, so it is as unusable
        // as a lost one's, and listed so (#2030 review). The platform isn't asked about it.
        let unusable = match WrapPolicy::from_code(wrapped.policy) {
            Some(policy) => *gone.entry(wrapped.policy).or_insert_with(|| {
                matches!(
                    kw.key_state(policy),
                    Ok(KeyState::Missing) | Err(WrapError::Invalidated)
                )
            }),
            None => true,
        };
        if unusable {
            doomed.push((row.fingerprint, wrapped));
        }
    }
    Ok(store.in_transaction(|tx| {
        let mut cleared = 0;
        for (fingerprint, judged) in &doomed {
            let still = tx
                .pgp_key(fingerprint)?
                .is_some_and(|row| row.wrapped.as_ref() == Some(judged));
            if still && tx.clear_pgp_wrapped_private(fingerprint)? {
                cleared += 1;
            }
        }
        Ok(cleared)
    })?)
}

/// In debug builds, every address in every user id must be on an RFC 2606 domain.
fn check_test_user_ids<'a>(ids: impl IntoIterator<Item = &'a [u8]>) -> Result<(), PgpError> {
    if cfg!(debug_assertions) && !ids.into_iter().all(is_test_user_id) {
        return Err(PgpError::NotATestKey);
    }
    Ok(())
}

/// Whether every address in a user id is on a domain RFC 2606 reserves: each word with an `@` in
/// it, wherever it stands (in angle brackets or not, one or several), must end in such a domain.
/// A user id with no `@` passes.
pub fn is_test_user_id(user_id: &[u8]) -> bool {
    let text = String::from_utf8_lossy(user_id);
    text.split(|c: char| c.is_whitespace() || "<>()[],;:\"'".contains(c))
        .filter(|word| word.contains('@'))
        .all(|word| {
            let domain = word
                .rsplit_once('@')
                .map(|(_, d)| d.trim_end_matches('.').to_ascii_lowercase())
                .unwrap_or_default();
            is_test_domain(&domain)
        })
}

fn is_test_domain(domain: &str) -> bool {
    const SECOND_LEVEL: [&str; 3] = ["example.com", "example.net", "example.org"];
    const TOP_LEVEL: [&str; 4] = ["test", "example", "invalid", "localhost"];
    SECOND_LEVEL
        .iter()
        .chain(TOP_LEVEL.iter())
        .any(|d| domain == *d || domain.ends_with(&format!(".{d}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_rfc_2606_addresses_are_test_user_ids() {
        for ok in [
            "Alice <alice@example.org>",
            "bob@EXAMPLE.COM",
            "Carol <carol@mail.example.net>",
            "dave@host.test",
            "Erin <erin@x.example>",
            "frank@localhost",
            "no address at all",
        ] {
            assert!(is_test_user_id(ok.as_bytes()), "{ok}");
        }
        for real in [
            "Real Person <someone@gmail.com>",
            "x@example.org.evil.com",
            "x@notexample.org",
            "x@example.co",
            "<x@test.com>",
            // #857 review: an address outside the brackets, or empty brackets after one.
            "someone@gmail.com <>",
            "<a@example.org> b@gmail.com",
            "Two <a@example.org>, <b@gmail.com>",
            "x@",
        ] {
            assert!(!is_test_user_id(real.as_bytes()), "{real}");
        }
    }
}
