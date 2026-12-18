//! S/MIME certificates in the store (#665, ADR 0015): add the account's own or a correspondent's
//! certificate, import a `.p12`, list, delete, and find the certificates for an address.
//!
//! Only public certificates are stored. A private key passes through here once, on import: the
//! `.p12` is parsed by `mailcrane_smime::pkcs12`, its PKCS #8 key goes straight to the platform
//! keystore ([`SmimeKeyStore::import_private_key`]) and is zeroised when the parsed contents drop,
//! before this returns. The keystore alias is [`key_alias`] of the account and the certificate's
//! fingerprint, so nothing about the key is stored either.
//!
//! Sending (#668): [`protect`] signs and encrypts a message, [`encrypt_to_self`] makes a draft's
//! server copy, and [`choose_scheme`] picks S/MIME or OpenPGP.
//!
//! Nothing here reaches the app yet: the FFI exports are #666's, and it all stays behind the
//! crypto flag (#669).

pub use mailcrane_smime::pkcs12::Pkcs12Error;
pub use mailcrane_smime::{CertError, CertInfo, KeyOpsError, SmimeKeyOps, SmimeKeyStore};
pub use mailcrane_store::{SmimeCertRow, SmimeCertSource};

mod choose;
pub mod open;
mod send;

pub use choose::{choose_scheme, ChoiceReason, SchemeChoice};
pub(crate) use send::NoSmimeKeys;
pub use send::{encrypt_to_self, protect, SmimeProtectError, MAX_SEND_RECIPIENTS};

use std::sync::{Mutex, MutexGuard, PoisonError};

use mailcrane_smime::pkcs12::{self, Pkcs12Contents};
use mailcrane_store::{AccountId, Store, StoreError, MAX_SMIME_CAPABILITIES_BYTES};

/// Why an S/MIME certificate operation failed. No variant carries key material, a password or
/// input bytes.
#[derive(Debug, thiserror::Error)]
pub enum SmimeError {
    /// The certificate was refused (too large, malformed).
    #[error(transparent)]
    Cert(#[from] CertError),
    /// The `.p12` was refused (wrong password, malformed, an obsolete cipher, no key, …).
    #[error(transparent)]
    Pkcs12(#[from] Pkcs12Error),
    /// The platform keystore failed.
    #[error(transparent)]
    KeyStore(#[from] KeyOpsError),
    /// The store failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// No account has this id.
    #[error("no such account")]
    NoAccount,
    /// The certificate can neither sign nor be encrypted to (its key usage, extended key usage or
    /// algorithm rules it out), so it is no use as the account's own.
    #[error("the certificate can't be used for S/MIME")]
    Unusable,
    /// An RSA key under 2048 bits: it still verifies, but Mailcrane doesn't send with it
    /// (ADR 0015, decision 5).
    #[error("the key is too weak to send with")]
    WeakKey,
}

/// The prefix of every keystore alias of `account`, for deleting them with the account.
pub fn key_alias_prefix(account: AccountId) -> String {
    format!("mailcrane-smime-{}-", account.0)
}

/// The keystore alias of the account's own certificate with this fingerprint. Account ids are
/// never reused (ADR 0013), so an alias never outlives its account into another's.
pub fn key_alias(account: AccountId, fingerprint: &str) -> String {
    format!("{}{fingerprint}", key_alias_prefix(account))
}

/// Held while keystore keys and `own` rows change together (import, add own, delete), so a delete
/// can't run between an import's keystore write and its row (which would leave an own row without
/// its key) and an import can't promote a row a delete has just read. One app process changes
/// them; these calls are rare and short, so one lock for every account is enough.
static KEY_CHANGES: Mutex<()> = Mutex::new(());

fn key_changes() -> MutexGuard<'static, ()> {
    // The guarded data is `()`: a panic elsewhere while holding it leaves nothing inconsistent.
    KEY_CHANGES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn row_of(
    account: AccountId,
    info: &CertInfo,
    source: SmimeCertSource,
    capabilities: Option<Vec<u8>>,
    now: i64,
) -> SmimeCertRow {
    SmimeCertRow {
        account,
        fingerprint: info.fingerprint.clone(),
        source,
        der: info.der.clone(),
        subject: info.subject.clone(),
        not_before: info.not_before,
        not_after: info.not_after,
        can_sign: info.can_sign,
        can_encrypt: info.can_encrypt,
        capabilities,
        added_at: now,
        addresses: info.addresses.clone(),
    }
}

fn check_account(store: &Store, account: AccountId) -> Result<(), SmimeError> {
    match store.get_account(account)? {
        Some(_) => Ok(()),
        None => Err(SmimeError::NoAccount),
    }
}

/// Whether `info` may be the account's own certificate: it signs or decrypts, and isn't weak.
fn check_own(info: &CertInfo) -> Result<(), SmimeError> {
    if info.key.weak {
        return Err(SmimeError::WeakKey);
    }
    if !info.can_sign && !info.can_encrypt {
        return Err(SmimeError::Unusable);
    }
    Ok(())
}

/// Stores a correspondent's certificate (DER or BER) for `account`, with the SMIMECapabilities
/// attribute its signature carried, if any. Capabilities that don't parse, or are over
/// [`MAX_SMIME_CAPABILITIES_BYTES`], are dropped rather than failing the certificate. Adding the
/// same certificate again keeps one row; it never turns the account's own certificate into a
/// peer's. Nothing is trusted because it is stored: only #667, after a verified and trusted
/// signature, calls this.
pub fn add_peer_certificate(
    store: &Store,
    account: AccountId,
    cert: &[u8],
    capabilities: Option<&[u8]>,
    now: i64,
) -> Result<CertInfo, SmimeError> {
    check_account(store, account)?;
    let info = mailcrane_smime::parse_certificate(cert)?;
    let capabilities = capabilities
        .filter(|c| !c.is_empty() && c.len() <= MAX_SMIME_CAPABILITIES_BYTES)
        .filter(|c| mailcrane_smime::parse_smime_capabilities(c).is_ok())
        .map(<[u8]>::to_vec);
    store.add_smime_cert(&row_of(
        account,
        &info,
        SmimeCertSource::Peer,
        capabilities,
        now,
    ))?;
    Ok(info)
}

/// Stores `cert` as the account's own certificate, for a key the keystore already holds under
/// [`key_alias`] (re-adding a certificate whose row was lost). Without that key it is
/// [`KeyOpsError::AliasMissing`]: an own row always has its key.
pub fn add_own_certificate(
    store: &Store,
    keys: &dyn SmimeKeyOps,
    account: AccountId,
    cert: &[u8],
    now: i64,
) -> Result<CertInfo, SmimeError> {
    check_account(store, account)?;
    let info = mailcrane_smime::parse_certificate(cert)?;
    check_own(&info)?;
    let _changes = key_changes();
    if !keys.has_key(&key_alias(account, &info.fingerprint)) {
        return Err(KeyOpsError::AliasMissing.into());
    }
    store.add_smime_cert(&row_of(account, &info, SmimeCertSource::Own, None, now))?;
    Ok(info)
}

/// Imports a `.p12` file as the account's own certificate: its private key goes to the keystore
/// under [`key_alias`] with the file's certificate chain (leaf first), and the leaf certificate is
/// stored as `own`. Returns the leaf. The other certificates in the file (usually the issuing CAs)
/// go to the keystore with the key, not to the store.
///
/// The key's PKCS #8 bytes are zeroised before this returns, on errors too; `password` is the
/// caller's to wipe. A key the keystore already holds under the alias is kept, never overwritten
/// (re-importing only restores a lost row). If storing the certificate fails, a key this call put
/// in the keystore is deleted again, and so is one a failed keystore import may have half-written,
/// so a failed import leaves both as they were.
pub fn import_pkcs12(
    store: &Store,
    keystore: &dyn SmimeKeyStore,
    account: AccountId,
    p12: &[u8],
    password: &str,
    now: i64,
) -> Result<CertInfo, SmimeError> {
    check_account(store, account)?;
    let Pkcs12Contents { leaf, chain, key } = pkcs12::parse(p12, password)?;
    check_own(&leaf)?;
    let _changes = key_changes();
    let alias = key_alias(account, &leaf.fingerprint);
    // A key already under this alias is never replaced: it is the one this certificate was
    // imported with, and a second file's key (which pkcs12::parse may match to the leaf only by
    // localKeyId) could differ. To replace it, delete the certificate first.
    // `key_present`, not `has_key`: a lookup that fails stops the import, never reads as "no key".
    let had_key = keystore.key_present(&alias)?;
    let imported = if had_key {
        Ok(())
    } else {
        let mut ders = Vec::with_capacity(chain.len().saturating_add(1));
        ders.push(leaf.der.clone());
        ders.extend(chain.into_iter().map(|c| c.der));
        keystore.import_private_key(&alias, key.algorithm(), key.pkcs8_der(), &ders)
    };
    // The key is wiped here (PrivateKeyMaterial zeroises on drop), before anything else runs.
    drop(key);
    if let Err(e) = imported {
        // A platform keystore can fail after writing the key entry (while storing the chain, say).
        // Best effort: the import error is the one to report.
        let _ = keystore.delete_key(&alias);
        return Err(e.into());
    }
    if let Err(e) = store.add_smime_cert(&row_of(account, &leaf, SmimeCertSource::Own, None, now)) {
        if !had_key {
            // Best effort: the store error is the one to report.
            let _ = keystore.delete_key(&alias);
        }
        return Err(e.into());
    }
    Ok(leaf)
}

/// The account's certificates: its own first, then peers', each newest `not_before` first.
pub fn certificates(store: &Store, account: AccountId) -> Result<Vec<SmimeCertRow>, SmimeError> {
    Ok(store.smime_certs(account)?)
}

/// The account's certificates (own and peers') that claim `address`, compared without regard to
/// case: those valid at `now` first, newest `not_before` first, then the expired or not yet valid.
pub fn certificates_for_address(
    store: &Store,
    account: AccountId,
    address: &str,
    now: i64,
) -> Result<Vec<SmimeCertRow>, SmimeError> {
    Ok(store.smime_certs_for_address(account, address, now)?)
}

/// Deletes one of the account's certificates and the keystore key under its alias, whatever the
/// row's source: a key can outlive its own row (a key deletion that failed, then the same
/// certificate added again as a peer's), and this is how it goes. The row goes first, so an `own`
/// row is never left without its key. If deleting the key fails, the error is returned and the
/// key stays without a row: calling this again for the fingerprint deletes it, and
/// [`delete_account_keys`] does with the account. Returns whether a row was deleted.
pub fn delete_certificate(
    store: &Store,
    keystore: &dyn SmimeKeyStore,
    account: AccountId,
    fingerprint: &str,
) -> Result<bool, SmimeError> {
    let _changes = key_changes();
    let alias = key_alias(account, fingerprint);
    let own = store
        .smime_cert(account, fingerprint)?
        .is_some_and(|row| row.source == SmimeCertSource::Own);
    let deleted = store.delete_smime_cert(account, fingerprint)?;
    // No `has_key` check first: a platform's `has_key` can be false for a key that is there (an
    // invalidated one, a lookup that failed), and `delete_key` of a missing alias is no error.
    // Only an own row's key failure is reported: under a peer's (or no) row a key is a leftover,
    // which the sweep deletes later, and the removal the caller asked for did happen.
    match keystore.delete_key(&alias) {
        Err(e) if own => Err(e.into()),
        _ => Ok(deleted),
    }
}

/// Deletes every keystore key of `account` (its rows go with the account by cascade). Call it when
/// the account is removed. Every key is tried even when one fails (nothing would list a key left
/// behind later); then the first failure is returned, otherwise how many keys were deleted.
pub fn delete_account_keys(
    keystore: &dyn SmimeKeyStore,
    account: AccountId,
) -> Result<usize, SmimeError> {
    let _changes = key_changes();
    let prefix = key_alias_prefix(account);
    let mut n = 0usize;
    let mut first_error = None;
    for alias in keystore.aliases()? {
        if alias.starts_with(&prefix) {
            match keystore.delete_key(&alias) {
                Ok(()) => n = n.saturating_add(1),
                Err(e) => {
                    first_error.get_or_insert(e);
                }
            }
        }
    }
    match first_error {
        Some(e) => Err(e.into()),
        None => Ok(n),
    }
}

/// What every S/MIME keystore alias starts with ([`key_alias`]).
const ALIAS_PREFIX: &str = "mailcrane-smime-";

/// The account and fingerprint an alias names, only when it is exactly what [`key_alias`] makes
/// of them: a decimal account id with no sign or leading zero, then a 64-character upper-case hex
/// fingerprint. Any other name (another app component's alias, a lower-case or short fingerprint,
/// a padded number) is `None`: the sweep never deletes a name it doesn't own.
fn parse_alias(alias: &str) -> Option<(AccountId, &str)> {
    let rest = alias.strip_prefix(ALIAS_PREFIX)?;
    let (id, fingerprint) = rest.split_once('-')?;
    let is_hex_upper = |c: char| c.is_ascii_digit() || ('A'..='F').contains(&c);
    if fingerprint.len() != 64 || !fingerprint.chars().all(is_hex_upper) {
        return None;
    }
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let account = AccountId(id.parse().ok()?);
    // Round trip: "007" parses to 7, but 7's alias is "…-7-…", so "…-007-…" isn't ours.
    (key_alias(account, fingerprint) == alias).then_some((account, fingerprint))
}

/// Deletes every S/MIME keystore key with no `own` row for its account and fingerprint: a key
/// whose row is gone (a key deletion that failed, an account removal whose key deletion failed,
/// the process killed between an import's keystore write and its row). Call it at app start, off
/// the main thread. Aliases that aren't exactly [`key_alias`]'s form are never touched. A store
/// read that fails stops the sweep before anything more is deleted (a key is deleted only when its
/// row is known to be missing); a key deletion that fails doesn't stop the others, and the first
/// such failure is returned. Otherwise returns how many keys were deleted.
pub fn sweep_orphan_keys(store: &Store, keystore: &dyn SmimeKeyStore) -> Result<usize, SmimeError> {
    let _changes = key_changes();
    let mut n = 0usize;
    let mut first_error = None;
    for alias in keystore.aliases()? {
        let Some((account, fingerprint)) = parse_alias(&alias) else {
            continue;
        };
        let own = store
            .smime_cert(account, fingerprint)?
            .is_some_and(|row| row.source == SmimeCertSource::Own);
        if own {
            continue;
        }
        match keystore.delete_key(&alias) {
            Ok(()) => n = n.saturating_add(1),
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    match first_error {
        Some(e) => Err(e.into()),
        None => Ok(n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FPR: &str = "3B4F7C0E1D2A39485766758493A2B1C0D0E0F0010203040506070809A0B0C0D0";

    #[test]
    fn only_key_alias_names_parse() {
        assert_eq!(FPR.len(), 64);
        for id in [0_i64, 1, 42, i64::MAX] {
            let alias = key_alias(AccountId(id), FPR);
            assert_eq!(parse_alias(&alias), Some((AccountId(id), FPR)), "{alias}");
        }
        let lower = FPR.to_ascii_lowercase();
        for bad in [
            "mailcrane_secrets_v1".to_owned(),
            "mailcrane_at_rest_v1".to_owned(),
            "mailcrane_at_rest_auth_v1".to_owned(),
            format!("mailcrane-smime-1-{lower}"),
            format!("mailcrane-smime-1-{}", &FPR[..63]),
            format!("mailcrane-smime-1-{FPR}0"),
            format!("mailcrane-smime-1-{FPR}-x"),
            format!("mailcrane-smime-01-{FPR}"),
            format!("mailcrane-smime-+1-{FPR}"),
            format!("mailcrane-smime--1-{FPR}"),
            format!("mailcrane-smime--{FPR}"),
            format!("mailcrane-smime-99999999999999999999-{FPR}"),
            format!("mailcrane-smime-1-{}G", &FPR[..63]),
            format!("Mailcrane-smime-1-{FPR}"),
            format!("x-mailcrane-smime-1-{FPR}"),
            "mailcrane-smime-".to_owned(),
            String::new(),
        ] {
            assert_eq!(parse_alias(&bad), None, "{bad}");
        }
    }
}
