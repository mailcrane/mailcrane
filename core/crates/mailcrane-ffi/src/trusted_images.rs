//! Senders whose remote images load without asking (#555, ADR 0012), per
//! account: an address or an exact domain. Values are normalised by the core;
//! the app passes what the user chose (usually [`ImageTrustOffer`]'s fields).

use mailcrane_core::trusted_images::{self, TrustError};
use mailcrane_store::{AccountId, Store};

/// What a trusted entry names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TrustKind {
    /// One address.
    Address,
    /// Every address at one exact domain (not its subdomains).
    Domain,
}

impl From<TrustKind> for mailcrane_store::TrustKind {
    fn from(k: TrustKind) -> Self {
        match k {
            TrustKind::Address => Self::Address,
            TrustKind::Domain => Self::Domain,
        }
    }
}

impl From<mailcrane_store::TrustKind> for TrustKind {
    fn from(k: mailcrane_store::TrustKind) -> Self {
        match k {
            mailcrane_store::TrustKind::Address => Self::Address,
            mailcrane_store::TrustKind::Domain => Self::Domain,
        }
    }
}

/// One trusted entry.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TrustedImageSender {
    pub kind: TrustKind,
    pub value: String,
    /// Unix seconds.
    pub created_at: i64,
}

/// The authenticated sender a message offers to trust (on `MessageDetail`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ImageTrustOffer {
    pub address: String,
    pub domain: String,
}

/// Why a trust-list call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum TrustedImagesFailure {
    /// The database couldn't be read or written.
    #[error("storage failed")]
    Storage,
    /// The value was refused: empty, too long, CR/LF/NUL, or not an address or domain.
    #[error("not an address or domain that can be trusted")]
    Invalid,
}

impl From<TrustError> for TrustedImagesFailure {
    fn from(e: TrustError) -> Self {
        match e {
            TrustError::Invalid => Self::Invalid,
            TrustError::Store(_) => Self::Storage,
        }
    }
}

fn open(db_path: &str) -> Result<Store, TrustedImagesFailure> {
    Store::open(db_path).map_err(|_| TrustedImagesFailure::Storage)
}

/// Always loads remote images from `value` (an address or exact domain) for
/// the account, when its From is authenticated. Trusting it again changes nothing.
#[uniffi::export]
pub fn trust_image_sender(
    db_path: String,
    account_id: i64,
    kind: TrustKind,
    value: String,
) -> Result<(), TrustedImagesFailure> {
    let store = open(&db_path)?;
    let now = crate::actions::now();
    Ok(trusted_images::trust(
        &store,
        AccountId(account_id),
        kind.into(),
        &value,
        now,
    )?)
}

/// Stops trusting `value`; from the next message opened, it asks again.
#[uniffi::export]
pub fn untrust_image_sender(
    db_path: String,
    account_id: i64,
    kind: TrustKind,
    value: String,
) -> Result<(), TrustedImagesFailure> {
    let store = open(&db_path)?;
    trusted_images::untrust(&store, AccountId(account_id), kind.into(), &value)?;
    Ok(())
}

/// The account's trusted entries, oldest first.
#[uniffi::export]
pub fn list_trusted_image_senders(
    db_path: String,
    account_id: i64,
) -> Result<Vec<TrustedImageSender>, TrustedImagesFailure> {
    let store = open(&db_path)?;
    let rows = trusted_images::list(&store, AccountId(account_id))
        .map_err(|_| TrustedImagesFailure::Storage)?;
    Ok(rows
        .into_iter()
        .map(|r| TrustedImageSender {
            kind: r.kind.into(),
            value: r.value,
            created_at: r.created_at,
        })
        .collect())
}
