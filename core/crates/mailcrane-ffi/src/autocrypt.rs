//! Autocrypt Level 1 for the apps (#528): the account's `prefer-encrypt` setting and the
//! recommendation the compose screen shows. Nothing here reaches the UI yet: it stays behind the
//! crypto flag (#529).

use mailcrane_core::pgp::autocrypt::{self, Recommendation};
use mailcrane_store::{AccountId, Store};

use crate::settings::SettingsFailure;

/// Level 1 "Provide a recommendation", weakest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AutocryptRecommendation {
    /// No usable key for some recipient: don't offer encryption.
    Disable,
    /// Encryption is possible but may not be readable: offer it, off.
    Discourage,
    /// Encryption is possible: offer it, off.
    Available,
    /// Encrypt by default.
    Encrypt,
}

impl From<Recommendation> for AutocryptRecommendation {
    fn from(r: Recommendation) -> Self {
        match r {
            Recommendation::Disable => Self::Disable,
            Recommendation::Discourage => Self::Discourage,
            Recommendation::Available => Self::Available,
            Recommendation::Encrypt => Self::Encrypt,
        }
    }
}

fn open(db_path: &str) -> Result<Store, SettingsFailure> {
    Store::open(db_path).map_err(|_| SettingsFailure::Storage)
}

/// Whether the account's `Autocrypt` header says `prefer-encrypt=mutual` (Level 1 "The Autocrypt
/// Header"). Off by default.
#[uniffi::export]
pub fn get_autocrypt_prefer_encrypt(
    db_path: String,
    account_id: i64,
) -> Result<bool, SettingsFailure> {
    open(&db_path)?
        .autocrypt_prefer_encrypt(AccountId(account_id))
        .map_err(|_| SettingsFailure::Storage)?
        .ok_or(SettingsFailure::NotFound)
}

/// Saves the account's `prefer-encrypt` setting.
#[uniffi::export]
pub fn set_autocrypt_prefer_encrypt(
    db_path: String,
    account_id: i64,
    mutual: bool,
) -> Result<(), SettingsFailure> {
    if open(&db_path)?
        .set_autocrypt_prefer_encrypt(AccountId(account_id), mutual)
        .map_err(|_| SettingsFailure::Storage)?
    {
        Ok(())
    } else {
        Err(SettingsFailure::NotFound)
    }
}

/// The recommendation for a message from the account to `recipients` (To, Cc and Bcc addresses),
/// now. `reply_to_encrypted` when the draft replies to an encrypted message.
#[uniffi::export]
pub fn autocrypt_recommendation(
    db_path: String,
    account_id: i64,
    recipients: Vec<String>,
    reply_to_encrypted: bool,
) -> Result<AutocryptRecommendation, SettingsFailure> {
    let store = open(&db_path)?;
    let recipients: Vec<&str> = recipients.iter().map(String::as_str).collect();
    autocrypt::recommend(
        &store,
        AccountId(account_id),
        &recipients,
        reply_to_encrypted,
        unix_now(),
    )
    .map(Into::into)
    .map_err(|e| {
        tracing::debug!(error = %e, "no Autocrypt recommendation");
        SettingsFailure::Storage
    })
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mailcrane_store::{NewAccount, Security};

    fn account(path: &str) -> i64 {
        Store::open(path)
            .expect("store")
            .insert_account(&NewAccount {
                display_name: "Ann".into(),
                email: "ann@example.org".into(),
                imap_host: "imap.example.org".into(),
                imap_port: 993,
                imap_security: Security::Tls,
                smtp_host: "smtp.example.org".into(),
                smtp_port: 465,
                smtp_security: Security::Tls,
                username: "ann".into(),
            })
            .expect("account")
            .0
    }

    #[test]
    fn prefer_encrypt_round_trips() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("a.db").to_string_lossy().into_owned();
        let id = account(&path);
        assert_eq!(get_autocrypt_prefer_encrypt(path.clone(), id), Ok(false));
        assert_eq!(set_autocrypt_prefer_encrypt(path.clone(), id, true), Ok(()));
        assert_eq!(get_autocrypt_prefer_encrypt(path.clone(), id), Ok(true));
        assert_eq!(
            set_autocrypt_prefer_encrypt(path.clone(), id + 1, true),
            Err(SettingsFailure::NotFound)
        );
        assert_eq!(
            get_autocrypt_prefer_encrypt(path, id + 1),
            Err(SettingsFailure::NotFound)
        );
    }

    #[test]
    fn no_key_is_disable() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("a.db").to_string_lossy().into_owned();
        let id = account(&path);
        assert_eq!(
            autocrypt_recommendation(path, id, vec!["bob@example.org".into()], true),
            Ok(AutocryptRecommendation::Disable)
        );
    }
}
