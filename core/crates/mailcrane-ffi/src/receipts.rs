//! Read receipts (#264, RFC 8098): the offer on `MessageDetail`, the Send
//! and Don't send answers, and the account's setting. Only a tap sends one:
//! nothing here runs from sync, a notification or opening the message.

use mailcrane_core::mdn::{self as core, ReceiptError};
use mailcrane_store::{AccountId, MessageId, ReadReceiptPolicy, Store};

use crate::actions::now;
use crate::messages::address_line;
use crate::settings::SettingsFailure;

/// A read receipt the reader may offer to send: "The sender asked for a read
/// receipt", with Send and Don't send.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ReceiptRequest {
    /// Where the receipt would go, for display: one line, each character no
    /// address can hold shown as U+FFFD (#2561).
    pub send_to: String,
}

impl From<core::ReceiptRequest> for ReceiptRequest {
    fn from(r: core::ReceiptRequest) -> Self {
        Self {
            send_to: address_line(&r.send_to),
        }
    }
}

/// Why a read receipt wasn't sent or turned down.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum ReceiptFailure {
    /// The message is gone.
    #[error("message not found")]
    NotFound,
    /// The message doesn't ask for a receipt now: answered already (a
    /// second tap, or on another device), or the setting changed. Hide the
    /// offer; nothing was sent.
    #[error("no read receipt asked for")]
    NotAsked,
    /// The receipt couldn't be built, or the local database failed.
    #[error("storage failure")]
    Storage,
}

impl From<ReceiptError> for ReceiptFailure {
    fn from(e: ReceiptError) -> Self {
        match e {
            ReceiptError::NotFound => Self::NotFound,
            ReceiptError::NotAsked => Self::NotAsked,
            ReceiptError::Build(_) | ReceiptError::Store(_) => Self::Storage,
        }
    }
}

/// Send: queues the read receipt in the outbox, with no Undo and no copy in
/// Sent, and marks the message so it isn't asked again. The app then runs
/// the outbox as for any queued message; offline, it waits there.
#[uniffi::export]
pub fn send_read_receipt(db_path: String, message_id: i64) -> Result<(), ReceiptFailure> {
    let store = Store::open(&db_path).map_err(|_| ReceiptFailure::Storage)?;
    Ok(core::send_read_receipt(
        &store,
        MessageId(message_id),
        now(),
    )?)
}

/// Don't send: sends nothing, and marks the message so it isn't asked again.
#[uniffi::export]
pub fn decline_read_receipt(db_path: String, message_id: i64) -> Result<(), ReceiptFailure> {
    let store = Store::open(&db_path).map_err(|_| ReceiptFailure::Storage)?;
    Ok(core::decline_read_receipt(
        &store,
        MessageId(message_id),
        now(),
    )?)
}

/// The account's read receipt setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ReceiptPolicy {
    /// Ask on each message that requests one (the default).
    Ask,
    /// Never send one, and never ask.
    Never,
}

/// The account's "Read receipts" setting.
#[uniffi::export]
pub fn get_read_receipt_policy(
    db_path: String,
    account_id: i64,
) -> Result<ReceiptPolicy, SettingsFailure> {
    let store = Store::open(&db_path).map_err(|_| SettingsFailure::Storage)?;
    let policy = store
        .read_receipt_policy(AccountId(account_id))
        .map_err(|_| SettingsFailure::Storage)?
        .ok_or(SettingsFailure::NotFound)?;
    Ok(match policy {
        ReadReceiptPolicy::Ask => ReceiptPolicy::Ask,
        ReadReceiptPolicy::Never => ReceiptPolicy::Never,
    })
}

/// Changes the account's "Read receipts" setting.
#[uniffi::export]
pub fn set_read_receipt_policy(
    db_path: String,
    account_id: i64,
    policy: ReceiptPolicy,
) -> Result<(), SettingsFailure> {
    let value = match policy {
        ReceiptPolicy::Ask => ReadReceiptPolicy::Ask,
        ReceiptPolicy::Never => ReadReceiptPolicy::Never,
    };
    let store = Store::open(&db_path).map_err(|_| SettingsFailure::Storage)?;
    if store
        .set_read_receipt_policy(AccountId(account_id), value)
        .map_err(|_| SettingsFailure::Storage)?
    {
        Ok(())
    } else {
        Err(SettingsFailure::NotFound)
    }
}

#[cfg(test)]
mod tests;
