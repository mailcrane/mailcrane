//! OpenPGP keys in the store (#525, ADR 0010): generate, import, export, delete.
//!
//! Public keys are kept in the clear. A user's own secret key is kept unlocked (without its
//! OpenPGP passphrase) and wrapped by the platform key through [`crate::secret_at_rest`], with the
//! fingerprint in the AAD; the unwrapped key never touches disk. When the platform key is gone
//! (a device transfer, the screen lock removed) the secret keys are [`PgpError::KeysUnavailable`]
//! and [`remove_unusable_secret_keys`] clears them so a new platform key can be made.
//!
//! Nothing here reaches the app yet: it stays behind the crypto flag (#529).

use mailcrane_pgp::{KeyError, KeyInfo, SecretKeyMaterial, SecretState};
use mailcrane_store::{AccountId, PgpKeyRow, Store, StoreError, WrappedPrivate};

use crate::secret_at_rest::{self, KeyWrap, WrapError, WrapPolicy, Wrapped};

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
    /// No stored key has this fingerprint, or it has no secret part.
    #[error("no such key")]
    NotFound,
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
            .field("account", &self.account)
            .finish()
    }
}

/// Makes a new key for `user_id` and stores it, its secret part wrapped under `policy`. Returns its
/// fingerprint.
pub fn generate(
    store: &Store,
    kw: &dyn KeyWrap,
    user_id: &str,
    account: Option<AccountId>,
    policy: WrapPolicy,
    now: i64,
) -> Result<String, PgpError> {
    let secret = mailcrane_pgp::generate(user_id)?;
    store_secret(store, kw, &secret, account, policy, now)?;
    Ok(secret.info().fingerprint.clone())
}

/// Imports every key in `input` (armored or binary; a keyring is fine). Public keys are stored
/// public; a secret key is unlocked with `passphrase` and stored wrapped under `policy`. Nothing is
/// stored unless every key is accepted: a wrong passphrase or a GnuPG stub refuses the whole
/// import. A key already stored is merged with the new copy, never replaced, so a stale or
/// stripped copy can't erase a revocation (#824 review). Returns the fingerprints.
pub fn import(
    store: &Store,
    kw: &dyn KeyWrap,
    input: &[u8],
    passphrase: Option<&[u8]>,
    account: Option<AccountId>,
    policy: WrapPolicy,
    now: i64,
) -> Result<Vec<String>, PgpError> {
    enum Ready {
        Public(Vec<u8>, KeyInfo),
        Secret(SecretKeyMaterial),
    }
    let mut ready = Vec::new();
    for key in mailcrane_pgp::parse_keys(input)? {
        check_test_key(key.info())?;
        ready.push(match key.secret_state() {
            SecretState::None => Ready::Public(key.public_key_bytes()?, key.info().clone()),
            SecretState::Stubbed => return Err(KeyError::StubbedSecret.into()),
            SecretState::Unlocked | SecretState::Locked => {
                Ready::Secret(mailcrane_pgp::unlock(key, passphrase)?)
            }
        });
    }
    let mut fingerprints = Vec::new();
    for item in ready {
        match item {
            Ready::Public(bytes, info) => {
                upsert_public(store, &bytes, &info, account, now)?;
                fingerprints.push(info.fingerprint);
            }
            Ready::Secret(secret) => {
                store_secret(store, kw, &secret, account, policy, now)?;
                fingerprints.push(secret.info().fingerprint.clone());
            }
        }
    }
    Ok(fingerprints)
}

/// The stored key's public part, ASCII-armored, to share.
pub fn export_public(store: &Store, fingerprint: &str) -> Result<String, PgpError> {
    let row = store.pgp_key(fingerprint)?.ok_or(PgpError::NotFound)?;
    Ok(mailcrane_pgp::public_armored(&row.public_key)?)
}

/// Every stored key, by fingerprint. A row whose public key no longer parses is left out.
pub fn list(store: &Store) -> Result<Vec<StoredKey>, PgpError> {
    Ok(store
        .pgp_keys()?
        .into_iter()
        .filter_map(|row| {
            let info = mailcrane_pgp::public_key_info(&row.public_key).ok()?;
            Some(StoredKey {
                info,
                has_secret: row.wrapped.is_some(),
                account: row.account,
                added_at: row.added_at,
            })
        })
        .collect())
}

/// Deletes a key, public and secret. Returns false if there was none.
pub fn delete(store: &Store, fingerprint: &str) -> Result<bool, PgpError> {
    Ok(store.delete_pgp_key(fingerprint)?)
}

/// The user's secret key, unwrapped, to sign or decrypt with. Held in memory only, zeroed on drop.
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
    Ok(secret)
}

/// Clears every secret key that can't be unwrapped any more because its platform key is gone,
/// keeping their public parts, so the policy's platform key can be made again (ADR 0010). Returns
/// how many were cleared.
pub fn remove_unusable_secret_keys(store: &Store, kw: &dyn KeyWrap) -> Result<usize, PgpError> {
    let mut cleared = 0;
    for row in store.pgp_keys()? {
        if row.wrapped.is_none() {
            continue;
        }
        // Usable, damaged or needing the screen lock: not this function's to clear.
        if matches!(
            secret_key(store, kw, &row.fingerprint),
            Err(PgpError::KeysUnavailable)
        ) && store.clear_pgp_wrapped_private(&row.fingerprint)?
        {
            cleared += 1;
        }
    }
    Ok(cleared)
}

fn store_secret(
    store: &Store,
    kw: &dyn KeyWrap,
    secret: &SecretKeyMaterial,
    account: Option<AccountId>,
    policy: WrapPolicy,
    now: i64,
) -> Result<(), PgpError> {
    let info = secret.info();
    let public = secret.public_key_bytes()?;
    let wrapped = secret_at_rest::wrap_secret(
        kw,
        policy,
        SECRET_LABEL,
        info.fingerprint.as_bytes(),
        secret.expose(),
        store.pgp_wrapped_under(policy.code())?,
    )?;
    upsert_public(store, &public, info, account, now)?;
    store.set_pgp_wrapped_private(
        &info.fingerprint,
        &WrappedPrivate {
            ciphertext: wrapped.ciphertext,
            nonce: wrapped.nonce,
            policy: policy.code(),
        },
    )?;
    Ok(())
}

/// Stores a public key, merged with the copy already stored, if any.
fn upsert_public(
    store: &Store,
    public: &[u8],
    info: &KeyInfo,
    account: Option<AccountId>,
    now: i64,
) -> Result<(), PgpError> {
    let (bytes, info) = match store.pgp_key(&info.fingerprint)? {
        Some(stored) => {
            let merged = mailcrane_pgp::merge_public(&stored.public_key, public)?;
            let merged_info = mailcrane_pgp::public_key_info(&merged)?;
            (merged, merged_info)
        }
        None => (public.to_vec(), info.clone()),
    };
    let primary_user_id = info
        .primary_user_id
        .and_then(|i| info.user_ids.get(i))
        .map(|id| String::from_utf8_lossy(id).into_owned());
    store.upsert_pgp_public_key(&PgpKeyRow {
        fingerprint: info.fingerprint.clone(),
        key_version: info.version,
        public_key: bytes,
        primary_user_id,
        created_at: info.created_at,
        added_at: now,
        account,
        wrapped: None,
    })?;
    Ok(())
}

/// In debug builds, every address in the key's user ids must be on an RFC 2606 domain.
fn check_test_key(info: &KeyInfo) -> Result<(), PgpError> {
    if cfg!(debug_assertions) && !info.user_ids.iter().all(|id| is_test_user_id(id)) {
        return Err(PgpError::NotATestKey);
    }
    Ok(())
}

/// Whether a user id's address (in angle brackets, or the whole id when it's a bare address) is on
/// a domain RFC 2606 reserves. A user id with no address passes.
pub fn is_test_user_id(user_id: &[u8]) -> bool {
    let text = String::from_utf8_lossy(user_id);
    let address = match (text.rfind('<'), text.rfind('>')) {
        (Some(open), Some(close)) if open < close => text.get(open + 1..close).unwrap_or(""),
        _ => text.trim(),
    };
    let Some((_, domain)) = address.rsplit_once('@') else {
        return true;
    };
    let domain = domain.trim_end_matches('.').to_ascii_lowercase();
    const SECOND_LEVEL: [&str; 3] = ["example.com", "example.net", "example.org"];
    const TOP_LEVEL: [&str; 4] = ["test", "example", "invalid", "localhost"];
    SECOND_LEVEL
        .iter()
        .any(|d| domain == *d || domain.ends_with(&format!(".{d}")))
        || TOP_LEVEL
            .iter()
            .any(|t| domain == *t || domain.ends_with(&format!(".{t}")))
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
        ] {
            assert!(!is_test_user_id(real.as_bytes()), "{real}");
        }
    }
}
